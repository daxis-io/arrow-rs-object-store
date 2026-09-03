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
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use js_sys::wasm_bindgen::{JsCast, JsValue, closure::Closure};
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
    #[error("browser response body made no progress before the read timeout")]
    Read,
}

#[derive(Debug, thiserror::Error)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
enum BrowserPolicyError {
    #[error("browser HTTP policy rejected URI scheme {0:?}")]
    Scheme(Option<String>),
    #[error("strict browser HTTPS policy rejected a redirect before following it")]
    Redirect,
}

#[derive(Debug, thiserror::Error)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
#[error("{0}")]
struct BrowserFetchPolicyInstallError(String);

#[derive(Debug, thiserror::Error)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
#[error("browser connect timeout is unsupported; use the overall request timeout instead")]
struct BrowserConnectTimeoutUnsupported;

#[derive(Debug)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
struct BrowserReqwestClient {
    client: reqwest::Client,
    allow_http: bool,
    timeout: Option<Duration>,
    read_timeout: Option<Duration>,
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
const STRICT_FETCH_HEADER: &str = "x-object-store-web-transport-policy";

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
const STRICT_FETCH_VALUE: &str = "strict-https-no-redirect";

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
const STRICT_REDIRECT_SENTINEL: &str = "object_store::web::redirect_rejected";

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
type StrictFetchClosure = Closure<dyn FnMut(JsValue, JsValue) -> js_sys::Promise>;

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
enum StrictFetchState {
    Uninitialized,
    Owned {
        wrapper_value: JsValue,
        _wrapper_closure: StrictFetchClosure,
    },
    Poisoned {
        reason: String,
        // A successful assignment may have installed this function even when
        // read-back verification fails. Keep its Rust closure alive.
        _wrapper_closure: Option<StrictFetchClosure>,
    },
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
thread_local! {
    static STRICT_FETCH_STATE: std::cell::RefCell<StrictFetchState> =
        const { std::cell::RefCell::new(StrictFetchState::Uninitialized) };
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn rejected_promise(error: JsValue) -> js_sys::Promise {
    js_sys::Promise::reject(&error)
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn call_fetch(
    fetch: &js_sys::Function,
    global: &JsValue,
    input: &JsValue,
    init: &JsValue,
) -> js_sys::Promise {
    match fetch
        .call2(global, input, init)
        .and_then(|value| value.dyn_into::<js_sys::Promise>())
    {
        Ok(promise) => promise,
        Err(error) => rejected_promise(error),
    }
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn strict_fetch_request(input: &JsValue) -> Result<Option<JsValue>, JsValue> {
    // Fetch also accepts strings and stringifiable objects. Only inspect an
    // actual Request so every ambient input remains owned by native Fetch.
    // Calling Request[Symbol.hasInstance] is equivalent to the generated Web
    // API `instanceof Request` check without adding another direct dependency.
    let global = js_sys::global();
    let request_constructor = js_sys::Reflect::get(&global, &JsValue::from_str("Request"))?
        .dyn_into::<js_sys::Function>()?;
    let has_instance = js_sys::Reflect::get(
        request_constructor.as_ref(),
        js_sys::Symbol::has_instance().as_ref(),
    )?
    .dyn_into::<js_sys::Function>()?;
    if has_instance
        .call1(request_constructor.as_ref(), input)?
        .as_bool()
        != Some(true)
    {
        return Ok(None);
    }

    let headers = js_sys::Reflect::get(input, &JsValue::from_str("headers"))?;
    let get = js_sys::Reflect::get(&headers, &JsValue::from_str("get"))?
        .dyn_into::<js_sys::Function>()?;
    let value = get.call1(&headers, &JsValue::from_str(STRICT_FETCH_HEADER))?;
    if value.as_string().as_deref() != Some(STRICT_FETCH_VALUE) {
        return Ok(None);
    }

    let headers_constructor = js_sys::Reflect::get(&global, &JsValue::from_str("Headers"))?
        .dyn_into::<js_sys::Function>()?;
    let copied_headers =
        js_sys::Reflect::construct(&headers_constructor, &js_sys::Array::of1(&headers))?;
    let delete = js_sys::Reflect::get(&copied_headers, &JsValue::from_str("delete"))?
        .dyn_into::<js_sys::Function>()?;
    delete.call1(&copied_headers, &JsValue::from_str(STRICT_FETCH_HEADER))?;

    let request_init = js_sys::Object::new();
    js_sys::Reflect::set(
        &request_init,
        &JsValue::from_str("headers"),
        &copied_headers,
    )?;
    js_sys::Reflect::set(
        &request_init,
        &JsValue::from_str("redirect"),
        &JsValue::from_str("manual"),
    )?;
    let args = js_sys::Array::new();
    args.push(input);
    args.push(&request_init);
    js_sys::Reflect::construct(&request_constructor, &args).map(Some)
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn install_strict_fetch_wrapper() -> Result<(), BrowserFetchPolicyInstallError> {
    // reqwest's WASM client currently exposes no Fetch redirect-mode setting.
    // Install one marker-scoped wrapper around the host Fetch function so only
    // strict object_store requests are cloned with `redirect: "manual"`. The
    // marker is removed before dispatch and all unmarked Fetch calls preserve
    // their original input and init arguments.
    let existing = STRICT_FETCH_STATE.with(|state| match &*state.borrow() {
        StrictFetchState::Uninitialized => None,
        StrictFetchState::Owned { .. } => Some(Ok(())),
        StrictFetchState::Poisoned { reason, .. } => Some(Err(BrowserFetchPolicyInstallError(
            strict_fetch_policy_error(reason),
        ))),
    });
    if let Some(existing) = existing {
        existing?;
        return validate_strict_fetch_ownership();
    }

    let global = js_sys::global();
    let original = js_sys::Reflect::get(&global, &JsValue::from_str("fetch"))
        .and_then(|value| value.dyn_into::<js_sys::Function>())
        .map_err(|error| {
            poison_strict_fetch(
                format!("browser global Fetch is unavailable: {error:?}"),
                None,
            )
        })?;
    let wrapper_global = global.clone();
    let wrapper_fetch = original.clone();
    let wrapper = Closure::wrap(Box::new(move |input: JsValue, init: JsValue| {
        let request = match strict_fetch_request(&input) {
            Ok(Some(request)) => request,
            Ok(None) => return call_fetch(&wrapper_fetch, &wrapper_global, &input, &init),
            Err(error) => return rejected_promise(error),
        };
        let promise = call_fetch(
            &wrapper_fetch,
            &wrapper_global,
            &request,
            &JsValue::UNDEFINED,
        );
        wasm_bindgen_futures::future_to_promise(async move {
            match wasm_bindgen_futures::JsFuture::from(promise).await {
                Ok(response) => {
                    let response_type =
                        js_sys::Reflect::get(&response, &JsValue::from_str("type"))?;
                    if response_type.as_string().as_deref() == Some("opaqueredirect") {
                        Err(JsValue::from_str(STRICT_REDIRECT_SENTINEL))
                    } else {
                        Ok(response)
                    }
                }
                Err(error) => Err(error),
            }
        })
    })
        as Box<dyn FnMut(JsValue, JsValue) -> js_sys::Promise>);
    let wrapper_value = wrapper.as_ref().clone();

    match js_sys::Reflect::set(&global, &JsValue::from_str("fetch"), &wrapper_value) {
        Err(error) => {
            return Err(poison_strict_fetch(
                format!("global Fetch assignment threw: {error:?}"),
                Some(wrapper),
            ));
        }
        Ok(false) => {
            return Err(poison_strict_fetch(
                "global Fetch rejected assignment".into(),
                Some(wrapper),
            ));
        }
        Ok(true) => {}
    }

    let observed = match js_sys::Reflect::get(&global, &JsValue::from_str("fetch")) {
        Ok(observed) => observed,
        Err(error) => {
            return Err(poison_strict_fetch(
                format!("global Fetch read-back threw: {error:?}"),
                Some(wrapper),
            ));
        }
    };
    if observed.dyn_ref::<js_sys::Function>().is_none() {
        return Err(poison_strict_fetch(
            "global Fetch read-back is not callable".into(),
            Some(wrapper),
        ));
    }
    if !js_sys::Object::is(&observed, &wrapper_value) {
        return Err(poison_strict_fetch(
            "global Fetch did not retain the installed wrapper".into(),
            Some(wrapper),
        ));
    }

    STRICT_FETCH_STATE.with(|state| {
        *state.borrow_mut() = StrictFetchState::Owned {
            wrapper_value,
            _wrapper_closure: wrapper,
        };
    });
    Ok(())
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn strict_fetch_policy_error(reason: &str) -> String {
    format!("strict browser Fetch redirect-policy enforcement failed: {reason}")
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn poison_strict_fetch(
    reason: String,
    wrapper_closure: Option<StrictFetchClosure>,
) -> BrowserFetchPolicyInstallError {
    STRICT_FETCH_STATE.with(|state| {
        let mut state = state.borrow_mut();
        let previous = std::mem::replace(&mut *state, StrictFetchState::Uninitialized);
        let wrapper_closure = wrapper_closure.or_else(|| match previous {
            StrictFetchState::Owned {
                _wrapper_closure, ..
            }
            | StrictFetchState::Poisoned {
                _wrapper_closure: Some(_wrapper_closure),
                ..
            } => Some(_wrapper_closure),
            StrictFetchState::Uninitialized
            | StrictFetchState::Poisoned {
                _wrapper_closure: None,
                ..
            } => None,
        });
        *state = StrictFetchState::Poisoned {
            reason: reason.clone(),
            _wrapper_closure: wrapper_closure,
        };
    });
    BrowserFetchPolicyInstallError(strict_fetch_policy_error(&reason))
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn validate_strict_fetch_ownership() -> Result<(), BrowserFetchPolicyInstallError> {
    let expected = STRICT_FETCH_STATE.with(|state| match &*state.borrow() {
        StrictFetchState::Owned { wrapper_value, .. } => Ok(wrapper_value.clone()),
        StrictFetchState::Poisoned { reason, .. } => Err(BrowserFetchPolicyInstallError(
            strict_fetch_policy_error(reason),
        )),
        StrictFetchState::Uninitialized => Err(BrowserFetchPolicyInstallError(
            strict_fetch_policy_error("strict Fetch wrapper is not installed"),
        )),
    })?;

    let global = js_sys::global();
    let observed = js_sys::Reflect::get(&global, &JsValue::from_str("fetch"))
        .map_err(|error| format!("global Fetch ownership read threw: {error:?}"));
    let verification = observed.and_then(|observed| {
        if observed.dyn_ref::<js_sys::Function>().is_none() {
            return Err("global Fetch is no longer callable".into());
        }
        if !js_sys::Object::is(&observed, &expected) {
            return Err("global Fetch wrapper ownership was lost".into());
        }
        Ok(())
    });
    if let Err(reason) = verification {
        return Err(poison_strict_fetch(reason, None));
    }
    Ok(())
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
    /// A deterministic browser transport policy rejected the request
    ///
    /// Will not be automatically retried
    Policy,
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
            let mut source = Some(&e as &(dyn Error + 'static));
            let mut redirect_rejected = false;
            while let Some(error) = source {
                if error.to_string().contains(STRICT_REDIRECT_SENTINEL) {
                    redirect_rejected = true;
                    break;
                }
                source = error.source();
            }
            if redirect_rejected {
                return Self::new(HttpErrorKind::Policy, BrowserPolicyError::Redirect);
            }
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
        use http_body_util::{Empty, StreamBody};
        use wasm_bindgen_futures::spawn_local;

        let (mut parts, body) = req.into_parts();
        let scheme = parts.uri.scheme_str();
        let allowed = scheme == Some("https") || (self.allow_http && scheme == Some("http"));
        if !allowed {
            return Err(HttpError::new(
                HttpErrorKind::Policy,
                BrowserPolicyError::Scheme(scheme.map(ToOwned::to_owned)),
            ));
        }
        if !self.allow_http {
            parts.headers.insert(
                http::header::HeaderName::from_static(STRICT_FETCH_HEADER),
                http::HeaderValue::from_static(STRICT_FETCH_VALUE),
            );
        }
        let url = parts.uri.to_string().parse().unwrap();
        let mut req = reqwest::Request::new(parts.method, url);
        *req.headers_mut() = parts.headers;
        *req.body_mut() = Some(body.into_reqwest());

        let (mut tx, rx) = mpsc::channel(1);
        let (tx_parts, rx_parts) = oneshot::channel();
        let (abort_handle, abort_registration) = AbortHandle::new_pair();
        let abort_guard = AbortOnDrop(abort_handle);
        let client = self.client.clone();
        let strict_https_policy = !self.allow_http;
        let request_started = web_time::Instant::now();
        let timeout = self.timeout;
        let read_timeout = self.read_timeout;

        spawn_local(async move {
            let bridge = async move {
                if strict_https_policy {
                    if let Err(error) = validate_strict_fetch_ownership() {
                        let _ = tx_parts.send(Err(HttpError::new(HttpErrorKind::Policy, error)));
                        drop(tx);
                        return;
                    }
                }
                // reqwest performs the global Fetch lookup when this future is
                // first polled. Keep creation and first poll adjacent to the
                // ownership check above, before constructing timeout resources.
                let res_fut = client.execute(req);
                let response = match browser_phase_timeout(request_started, timeout, None) {
                    Some((timeout, timeout_error)) => {
                        let request = Box::pin(res_fut);
                        let deadline = Box::pin(crate::client::runtime::browser_sleep(timeout));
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
                                    let deadline =
                                        Box::pin(crate::client::runtime::browser_sleep(timeout));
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
            if options.connect_timeout.is_some() {
                return Err(crate::Error::NotSupported {
                    source: Box::new(BrowserConnectTimeoutUnsupported),
                });
            }
            let allow_http = options.allow_http.get()?;
            if !allow_http {
                install_strict_fetch_wrapper().map_err(|source| crate::Error::Generic {
                    store: "HTTP",
                    source: Box::new(source),
                })?;
            }
            let client = BrowserReqwestClient {
                client: options.client()?,
                allow_http,
                timeout: options.timeout.as_ref().map(|x| x.get()).transpose()?,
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
