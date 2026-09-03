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

use crate::client::header::{HeaderConfig, get_etag, header_meta};
use crate::client::retry::RetryContext;
use crate::client::{HttpError, HttpErrorKind, HttpResponse, HttpResponseBody};
use crate::path::Path;
use crate::{
    Attribute, Attributes, GetOptions, GetRange, GetResult, GetResultPayload, ObjectMeta, Result,
    RetryConfig,
};
use async_trait::async_trait;
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use http::StatusCode;
use http::header::ToStrError;
use http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_LANGUAGE, CONTENT_LENGTH,
    CONTENT_RANGE, CONTENT_TYPE,
};
use http_body_util::BodyExt;
use std::ops::Range;
use std::sync::Arc;
use tracing::info;

/// A client that can perform a get request
#[async_trait]
pub(crate) trait GetClient: Send + Sync + 'static {
    const STORE: &'static str;

    /// Configure the [`HeaderConfig`] for this client
    const HEADER_CONFIG: HeaderConfig;

    /// Whether the transport may transparently transform content-encoded bodies.
    const REQUIRE_IDENTITY_ENCODING: bool = cfg!(all(
        feature = "web",
        target_arch = "wasm32",
        target_os = "unknown"
    ));

    fn retry_config(&self) -> &RetryConfig;

    async fn get_request(
        &self,
        ctx: &mut RetryContext,
        path: &Path,
        options: GetOptions,
    ) -> Result<HttpResponse>;
}

/// Extension trait for [`GetClient`] that adds common retrieval functionality
#[async_trait]
pub(crate) trait GetClientExt {
    async fn get_opts(&self, location: &Path, options: GetOptions) -> Result<GetResult>;
}

#[async_trait]
impl<T: GetClient> GetClientExt for Arc<T> {
    async fn get_opts(&self, location: &Path, options: GetOptions) -> Result<GetResult> {
        let ctx = GetContext {
            location: location.clone(),
            options,
            client: Self::clone(self),
            retry_ctx: RetryContext::new(self.retry_config()),
        };

        ctx.get_result().await
    }
}

#[derive(Debug, Clone)]
struct ContentRange {
    /// The range of the object returned
    range: Range<u64>,
    /// The total size of the object being requested
    size: u64,
}

impl ContentRange {
    /// Parse a content range of the form `bytes <range-start>-<range-end>/<size>`
    ///
    /// <https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Content-Range>
    fn from_str(s: &str) -> Option<Self> {
        let rem = s.trim().strip_prefix("bytes ")?;
        let (range, size) = rem.split_once('/')?;
        let size = size.parse().ok()?;

        let (start_s, end_s) = range.split_once('-')?;

        let start = start_s.parse().ok()?;
        let end: u64 = end_s.parse().ok()?;
        let end = end.checked_add(1)?;

        if start >= end || end > size {
            return None;
        }

        Some(Self {
            size,
            range: start..end,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct IfRange(pub(crate) String);

/// Classifies a malformed or unsafe HTTP response to a GET request.
///
/// These errors are independent of the HTTP transport and are returned through
/// [`crate::Error::InvalidGetResponse`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GetResponseError {
    /// A request without `Range` received `206 Partial Content`.
    #[error("received partial response for request without a range")]
    UnsolicitedPartialResponse,

    /// A range request did not receive `206 Partial Content`.
    #[error("range request received non-partial HTTP status {status}")]
    NonPartialResponse {
        /// The unexpected HTTP status.
        status: StatusCode,
    },

    /// The response omitted `Content-Range`.
    #[error("Content-Range header not present in partial response")]
    MissingContentRange,

    /// The response contained an invalid `Content-Range` value.
    #[error("malformed Content-Range header: {actual:?}")]
    MalformedContentRange {
        /// The visible header value, or `None` when it was not valid text.
        actual: Option<String>,
    },

    /// The response range did not exactly match the requested interval.
    #[error("requested Content-Range {expected:?}, got {actual:?}")]
    UnexpectedContentRange {
        /// The exact requested range.
        expected: Range<u64>,
        /// The range declared by the response.
        actual: Range<u64>,
    },

    /// A resumed response changed the full object size.
    #[error("resumed response changed object size from {expected} to {actual}")]
    ChangedObjectSize {
        /// The original full object size.
        expected: u64,
        /// The resumed response's full object size.
        actual: u64,
    },

    /// A range response omitted `Content-Length`.
    #[error("Content-Length header not present in range response")]
    MissingContentLength,

    /// A range response contained an invalid `Content-Length` value.
    #[error("invalid Content-Length header: {actual:?}")]
    InvalidContentLength {
        /// The visible header value, or `None` when it was not valid text.
        actual: Option<String>,
    },

    /// `Content-Length` did not equal the exact response-range length.
    #[error("range response declared {actual} bytes, expected {expected}")]
    UnexpectedContentLength {
        /// The exact length implied by `Content-Range`.
        expected: u64,
        /// The declared response length.
        actual: u64,
    },

    /// A range response was content-encoded instead of identity encoded.
    #[error("range response used non-identity Content-Encoding {actual:?}")]
    EncodedRangeResponse {
        /// The visible encoding value, or `None` when it was not valid text.
        actual: Option<String>,
    },

    /// A body retry could not safely resume without a syntactically strong ETag.
    #[error("safe range resumption requires a strong ETag, got {actual:?}")]
    StrongValidatorRequired {
        /// The original ETag, if one was present.
        actual: Option<String>,
    },

    /// A resumed response did not preserve the original strong ETag.
    #[error("resumed response changed validator from {expected} to {actual:?}")]
    ChangedValidator {
        /// The original strong ETag.
        expected: String,
        /// The resumed response ETag, if present.
        actual: Option<String>,
    },

    /// A response body ended before its exact expected end offset.
    #[error("response body ended at byte {actual}, expected byte {expected}")]
    TruncatedBody {
        /// The expected exclusive end offset.
        expected: u64,
        /// The actual exclusive end offset reached.
        actual: u64,
    },

    /// A response body frame crossed its exact expected end offset.
    #[error("response body reached byte {actual}, beyond expected byte {expected}")]
    BodyTooLong {
        /// The expected exclusive end offset.
        expected: u64,
        /// The exclusive end offset the rejected frame would reach.
        actual: u64,
    },
}

#[derive(Debug, thiserror::Error)]
enum GetMetadataError {
    #[error(transparent)]
    Header {
        #[from]
        source: crate::client::header::Error,
    },

    #[error(transparent)]
    InvalidRangeRequest {
        #[from]
        source: crate::util::InvalidGetRange,
    },

    #[error("Cache-Control header contained non UTF-8 characters")]
    InvalidCacheControl { source: ToStrError },

    #[error("Content-Disposition header contained non UTF-8 characters")]
    InvalidContentDisposition { source: ToStrError },

    #[error("Content-Encoding header contained non UTF-8 characters")]
    InvalidContentEncoding { source: ToStrError },

    #[error("Content-Language header contained non UTF-8 characters")]
    InvalidContentLanguage { source: ToStrError },

    #[error("Content-Type header contained non UTF-8 characters")]
    InvalidContentType { source: ToStrError },

    #[error("Metadata value for \"{key:?}\" contained non UTF-8 characters")]
    InvalidMetadata { key: String },

    #[error(transparent)]
    InvalidResponse(#[from] GetResponseError),
}

/// Retry context for a streaming get request
struct GetContext<T: GetClient> {
    client: Arc<T>,
    location: Path,
    options: GetOptions,
    retry_ctx: RetryContext,
}

impl<T: GetClient> GetContext<T> {
    async fn get_result(mut self) -> Result<GetResult> {
        if let Some(r) = &self.options.range {
            r.is_valid().map_err(Self::generic_err)?;
        }

        let request = self
            .client
            .get_request(&mut self.retry_ctx, &self.location, self.options.clone())
            .await?;

        let (parts, body) = request.into_parts();
        let (range, meta) = get_range_meta_with_policy(
            T::HEADER_CONFIG,
            &self.location,
            self.options.range.as_ref(),
            &parts,
            T::REQUIRE_IDENTITY_ENCODING,
        )
        .map_err(|error| Self::metadata_err(&self.location, error))?;

        let attributes =
            get_attributes(T::HEADER_CONFIG, &parts.headers).map_err(Self::generic_err)?;
        let stream = self.retry_stream(body, meta.e_tag.clone(), range.clone(), meta.size);

        Ok(GetResult {
            payload: GetResultPayload::Stream(stream),
            meta,
            range,
            attributes,
            extensions: parts.extensions,
        })
    }

    fn retry_stream(
        self,
        body: HttpResponseBody,
        etag: Option<String>,
        range: Range<u64>,
        object_size: u64,
    ) -> BoxStream<'static, Result<Bytes>> {
        futures_util::stream::try_unfold(
            (self, body, etag, range, object_size),
            |(mut ctx, mut body, etag, mut range, object_size)| async move {
                loop {
                    let ret = match body.frame().await {
                        Some(ret) => ret,
                        None if range.start == range.end => return Ok(None),
                        None if !ctx.retry_ctx.exhausted() => match etag.as_deref() {
                            Some(etag) if is_strong_etag(etag) => Err(HttpError::new(
                                HttpErrorKind::Interrupted,
                                GetResponseError::TruncatedBody {
                                    expected: range.end,
                                    actual: range.start,
                                },
                            )),
                            _ => {
                                return Err(Self::response_err(
                                    &ctx.location,
                                    GetResponseError::StrongValidatorRequired { actual: etag },
                                ));
                            }
                        },
                        None => {
                            return Err(Self::response_err(
                                &ctx.location,
                                GetResponseError::TruncatedBody {
                                    expected: range.end,
                                    actual: range.start,
                                },
                            ));
                        }
                    };
                    match (ret, &etag) {
                        (Ok(frame), _) => match frame.into_data() {
                            Ok(bytes) => {
                                let next = range
                                    .start
                                    .checked_add(bytes.len() as u64)
                                    .ok_or_else(|| {
                                        Self::response_err(
                                            &ctx.location,
                                            GetResponseError::BodyTooLong {
                                                expected: range.end,
                                                actual: u64::MAX,
                                            },
                                        )
                                    })?;
                                if next > range.end {
                                    return Err(Self::response_err(
                                        &ctx.location,
                                        GetResponseError::BodyTooLong {
                                            expected: range.end,
                                            actual: next,
                                        },
                                    ));
                                }
                                range.start = next;
                                return Ok(Some((bytes, (ctx, body, etag, range, object_size))));
                            }
                            Err(_) => continue, // Isn't data frame
                        },
                        (Err(e), _) if range.start == range.end => {
                            return Err(Self::generic_err(e));
                        }
                        // Retry all response body errors
                        (Err(e), Some(etag))
                            if is_strong_etag(etag) && !ctx.retry_ctx.exhausted() =>
                        {
                            let sleep = ctx.retry_ctx.backoff();
                            info!(
                                "Encountered error while reading response body: {}. Retrying in {}s",
                                e,
                                sleep.as_secs_f32()
                            );

                            ctx.retry_ctx.sleep(sleep).await.map_err(Self::generic_err)?;

                            let mut options = GetOptions {
                                range: Some(GetRange::Bounded(range.clone())),
                                ..ctx.options.clone()
                            };
                            options.extensions.insert(IfRange(etag.clone()));

                            // Note: this will potentially retry internally if applicable
                            let request = ctx
                                .client
                                .get_request(&mut ctx.retry_ctx, &ctx.location, options)
                                .await?;

                            let (parts, retry_body) = request.into_parts();
                            if parts.status != StatusCode::PARTIAL_CONTENT {
                                return Err(Self::response_err(
                                    &ctx.location,
                                    GetResponseError::NonPartialResponse {
                                        status: parts.status,
                                    },
                                ));
                            }

                            let retry_etag = match get_etag(&parts.headers) {
                                Ok(etag) => Some(etag),
                                Err(crate::client::header::Error::MissingEtag) => None,
                                Err(error) => return Err(Self::generic_err(error)),
                            };

                            if retry_etag.as_deref() != Some(etag) {
                                return Err(Self::response_err(
                                    &ctx.location,
                                    GetResponseError::ChangedValidator {
                                        expected: etag.clone(),
                                        actual: retry_etag,
                                    },
                                ));
                            }

                            if T::REQUIRE_IDENTITY_ENCODING {
                                validate_identity_encoding(&parts.headers)
                                    .map_err(|error| Self::response_err(&ctx.location, error))?;
                            }
                            let content_range = validate_range_response(&parts.headers)
                                .map_err(|error| Self::response_err(&ctx.location, error))?;
                            if content_range.size != object_size {
                                return Err(Self::response_err(
                                    &ctx.location,
                                    GetResponseError::ChangedObjectSize {
                                        expected: object_size,
                                        actual: content_range.size,
                                    },
                                ));
                            }
                            let actual = content_range.range;

                            if actual != range {
                                return Err(Self::response_err(
                                    &ctx.location,
                                    GetResponseError::UnexpectedContentRange {
                                        expected: range,
                                        actual,
                                    },
                                ));
                            }
                            body = retry_body;
                        }
                        (Err(_), _) if !ctx.retry_ctx.exhausted() => {
                            return Err(Self::response_err(
                                &ctx.location,
                                GetResponseError::StrongValidatorRequired { actual: etag },
                            ));
                        }
                        (Err(e), _) if e.kind() == HttpErrorKind::Timeout => {
                            return Err(Self::generic_err(e));
                        }
                        (Err(_), _) => {
                            return Err(Self::response_err(
                                &ctx.location,
                                GetResponseError::TruncatedBody {
                                    expected: range.end,
                                    actual: range.start,
                                },
                            ));
                        }
                    }
                }
            },
        )
            .boxed()
    }

    fn generic_err<E: std::error::Error + Send + Sync + 'static>(e: E) -> crate::Error {
        crate::Error::Generic {
            store: T::STORE,
            source: Box::new(e),
        }
    }

    fn metadata_err(location: &Path, error: GetMetadataError) -> crate::Error {
        match error {
            GetMetadataError::InvalidResponse(source) => Self::response_err(location, source),
            error => Self::generic_err(error),
        }
    }

    fn response_err(location: &Path, source: GetResponseError) -> crate::Error {
        crate::Error::InvalidGetResponse {
            path: location.to_string(),
            source: Box::new(source),
        }
    }
}

#[cfg(test)]
fn get_range_meta(
    cfg: HeaderConfig,
    location: &Path,
    range: Option<&GetRange>,
    response: &http::response::Parts,
) -> Result<(Range<u64>, ObjectMeta), GetMetadataError> {
    get_range_meta_with_policy(cfg, location, range, response, false)
}

fn get_range_meta_with_policy(
    cfg: HeaderConfig,
    location: &Path,
    range: Option<&GetRange>,
    response: &http::response::Parts,
    require_identity_encoding: bool,
) -> Result<(Range<u64>, ObjectMeta), GetMetadataError> {
    if range.is_none() && response.status == StatusCode::PARTIAL_CONTENT {
        return Err(GetResponseError::UnsolicitedPartialResponse.into());
    }
    if require_identity_encoding {
        validate_identity_encoding(&response.headers)?;
    }
    let range_response = if range.is_some() {
        if response.status != StatusCode::PARTIAL_CONTENT {
            return Err(GetResponseError::NonPartialResponse {
                status: response.status,
            }
            .into());
        }
        Some(validate_range_response(&response.headers)?)
    } else {
        None
    };

    let mut meta = header_meta(location, &response.headers, cfg)?;
    let range = if let Some(expected) = range {
        let value = range_response.expect("range response validated above");
        let actual = value.range;

        // Update size to reflect the full size of the object (#5272)
        meta.size = value.size;

        let expected = expected.as_range(meta.size)?;
        if actual != expected {
            return Err(GetResponseError::UnexpectedContentRange { expected, actual }.into());
        }

        actual
    } else {
        0..meta.size
    };

    Ok((range, meta))
}

fn validate_range_response(headers: &http::HeaderMap) -> Result<ContentRange, GetResponseError> {
    let content_range = parse_range(headers)?;
    let content_length = headers
        .get(CONTENT_LENGTH)
        .ok_or(GetResponseError::MissingContentLength)?
        .to_str()
        .map_err(|_| GetResponseError::InvalidContentLength { actual: None })?;
    let declared = content_length
        .parse()
        .map_err(|_| GetResponseError::InvalidContentLength {
            actual: Some(content_length.into()),
        })?;
    let actual_length = content_range.range.end - content_range.range.start;
    if declared != actual_length {
        return Err(GetResponseError::UnexpectedContentLength {
            expected: actual_length,
            actual: declared,
        });
    }
    Ok(content_range)
}

pub(crate) fn validate_identity_encoding(
    headers: &http::HeaderMap,
) -> Result<(), GetResponseError> {
    let Some(value) = headers.get(CONTENT_ENCODING) else {
        return Ok(());
    };
    let encoding = value
        .to_str()
        .map_err(|_| GetResponseError::EncodedRangeResponse { actual: None })?;
    if !encoding.trim().eq_ignore_ascii_case("identity") {
        return Err(GetResponseError::EncodedRangeResponse {
            actual: Some(encoding.into()),
        });
    }
    Ok(())
}

fn is_strong_etag(etag: &str) -> bool {
    let bytes = etag.trim().as_bytes();
    if bytes.len() < 2 || bytes.first() != Some(&b'"') || bytes.last() != Some(&b'"') {
        return false;
    }

    bytes[1..bytes.len() - 1]
        .iter()
        .all(|byte| *byte == 0x21 || (0x23..=0x7e).contains(byte) || *byte >= 0x80)
}

/// Extracts the [CONTENT_RANGE] header
fn parse_range(headers: &http::HeaderMap) -> Result<ContentRange, GetResponseError> {
    let val = headers
        .get(CONTENT_RANGE)
        .ok_or(GetResponseError::MissingContentRange)?;

    let value = val
        .to_str()
        .map_err(|_| GetResponseError::MalformedContentRange { actual: None })?;

    ContentRange::from_str(value).ok_or_else(|| GetResponseError::MalformedContentRange {
        actual: Some(value.into()),
    })
}

/// Extracts [`Attributes`] from the response headers
fn get_attributes(
    cfg: HeaderConfig,
    headers: &http::HeaderMap,
) -> Result<Attributes, GetMetadataError> {
    macro_rules! parse_attributes {
        ($headers:expr, $(($header:expr, $attr:expr, $map_err:expr)),*) => {{
            let mut attributes = Attributes::new();
            $(
            if let Some(x) = $headers.get($header) {
                let x = x.to_str().map_err($map_err)?;
                attributes.insert($attr, x.to_string().into());
            }
            )*
            attributes
        }}
    }

    let mut attributes = parse_attributes!(
        headers,
        (CACHE_CONTROL, Attribute::CacheControl, |source| {
            GetMetadataError::InvalidCacheControl { source }
        }),
        (
            CONTENT_DISPOSITION,
            Attribute::ContentDisposition,
            |source| GetMetadataError::InvalidContentDisposition { source }
        ),
        (CONTENT_ENCODING, Attribute::ContentEncoding, |source| {
            GetMetadataError::InvalidContentEncoding { source }
        }),
        (CONTENT_LANGUAGE, Attribute::ContentLanguage, |source| {
            GetMetadataError::InvalidContentLanguage { source }
        }),
        (CONTENT_TYPE, Attribute::ContentType, |source| {
            GetMetadataError::InvalidContentType { source }
        })
    );

    // Add attributes that match the user-defined metadata prefix (e.g. x-amz-meta-)
    if let Some(prefix) = cfg.user_defined_metadata_prefix {
        for (key, val) in headers {
            if let Some(suffix) = key.as_str().strip_prefix(prefix) {
                if let Ok(val_str) = val.to_str() {
                    attributes.insert(
                        Attribute::Metadata(suffix.to_string().into()),
                        val_str.to_string().into(),
                    );
                } else {
                    return Err(GetMetadataError::InvalidMetadata {
                        key: key.to_string(),
                    });
                }
            }
        }
    }
    Ok(attributes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn response_error(error: &crate::Error) -> &GetResponseError {
        match error {
            crate::Error::InvalidGetResponse { source, .. } => source,
            error => panic!("expected InvalidGetResponse, got {error:?}"),
        }
    }

    fn metadata_response_error(error: &GetMetadataError) -> &GetResponseError {
        match error {
            GetMetadataError::InvalidResponse(source) => source,
            error => panic!("expected invalid response, got {error:?}"),
        }
    }

    fn make_response(
        object_size: usize,
        status: StatusCode,
        content_range: Option<&str>,
        headers: Option<Vec<(&str, &str)>>,
    ) -> http::response::Parts {
        let mut builder = http::Response::builder();
        if let Some(range) = content_range {
            builder = builder.header(CONTENT_RANGE, range);
        }

        if let Some(headers) = headers {
            for (key, value) in headers {
                builder = builder.header(key, value);
            }
        }

        builder
            .status(status)
            .header(CONTENT_LENGTH, object_size)
            .body(())
            .unwrap()
            .into_parts()
            .0
    }

    const CFG: HeaderConfig = HeaderConfig {
        etag_required: false,
        last_modified_required: false,
        version_header: None,
        user_defined_metadata_prefix: Some("x-test-meta-"),
    };

    #[derive(Debug)]
    struct CleanEofClient {
        requests: AtomicUsize,
        retry: RetryConfig,
    }

    #[derive(Debug)]
    struct NonStrongEofClient {
        requests: AtomicUsize,
        retry: RetryConfig,
        etag: Option<&'static str>,
    }

    #[derive(Debug)]
    struct InvalidRetryClient {
        requests: AtomicUsize,
        retry: RetryConfig,
        status: StatusCode,
        content_range: &'static str,
        retry_etag: Option<&'static str>,
        retry_body: &'static [u8],
    }

    #[derive(Debug)]
    struct StaticBodyClient {
        requests: AtomicUsize,
        retry: RetryConfig,
        declared_length: u64,
        body: &'static [u8],
        etag: Option<&'static str>,
    }

    #[derive(Debug)]
    struct ErrorBodyClient {
        retry: RetryConfig,
    }

    #[derive(Debug)]
    struct ExactThenErrorClient {
        requests: AtomicUsize,
        retry: RetryConfig,
    }

    #[async_trait]
    impl GetClient for CleanEofClient {
        const STORE: &'static str = "clean EOF";
        const HEADER_CONFIG: HeaderConfig = CFG;

        fn retry_config(&self) -> &RetryConfig {
            &self.retry
        }

        async fn get_request(
            &self,
            _ctx: &mut RetryContext,
            _path: &Path,
            options: GetOptions,
        ) -> Result<HttpResponse> {
            let request = self.requests.fetch_add(1, Ordering::Relaxed);
            let response = match request {
                0 => {
                    assert!(options.range.is_none());
                    http::Response::builder()
                        .header(CONTENT_LENGTH, 10)
                        .header(http::header::ETAG, "\"abc\"")
                        .body(HttpResponseBody::from(Bytes::from_static(b"hello")))
                        .unwrap()
                }
                1 => {
                    assert_eq!(options.range, Some(GetRange::Bounded(5..10)));
                    assert_eq!(
                        options
                            .extensions
                            .get::<IfRange>()
                            .map(|value| value.0.as_str()),
                        Some("\"abc\"")
                    );
                    http::Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_LENGTH, 5)
                        .header(CONTENT_RANGE, "bytes 5-9/10")
                        .header(http::header::ETAG, "\"abc\"")
                        .body(HttpResponseBody::from(Bytes::from_static(b"world")))
                        .unwrap()
                }
                _ => panic!("unexpected clean-EOF retry request {request}"),
            };
            Ok(response)
        }
    }

    #[async_trait]
    impl GetClient for NonStrongEofClient {
        const STORE: &'static str = "non-strong EOF";
        const HEADER_CONFIG: HeaderConfig = CFG;

        fn retry_config(&self) -> &RetryConfig {
            &self.retry
        }

        async fn get_request(
            &self,
            _ctx: &mut RetryContext,
            _path: &Path,
            options: GetOptions,
        ) -> Result<HttpResponse> {
            let request = self.requests.fetch_add(1, Ordering::Relaxed);
            assert_eq!(
                request, 0,
                "a truncated body without a strong ETag must not be retried"
            );
            assert!(options.range.is_none());

            let mut response = http::Response::builder().header(CONTENT_LENGTH, 10);
            if let Some(etag) = self.etag {
                response = response.header(http::header::ETAG, etag);
            }
            Ok(response
                .body(HttpResponseBody::from(Bytes::from_static(b"hello")))
                .unwrap())
        }
    }

    #[async_trait]
    impl GetClient for InvalidRetryClient {
        const STORE: &'static str = "invalid retry";
        const HEADER_CONFIG: HeaderConfig = CFG;

        fn retry_config(&self) -> &RetryConfig {
            &self.retry
        }

        async fn get_request(
            &self,
            _ctx: &mut RetryContext,
            _path: &Path,
            options: GetOptions,
        ) -> Result<HttpResponse> {
            let request = self.requests.fetch_add(1, Ordering::Relaxed);
            let response = match request {
                0 => {
                    assert!(options.range.is_none());
                    http::Response::builder()
                        .header(CONTENT_LENGTH, 10)
                        .header(http::header::ETAG, "\"abc\"")
                        .body(HttpResponseBody::from(Bytes::from_static(b"hello")))
                        .unwrap()
                }
                1 => {
                    assert_eq!(options.range, Some(GetRange::Bounded(5..10)));
                    assert_eq!(
                        options
                            .extensions
                            .get::<IfRange>()
                            .map(|value| value.0.as_str()),
                        Some("\"abc\"")
                    );
                    let mut response = http::Response::builder()
                        .status(self.status)
                        .header(CONTENT_LENGTH, self.retry_body.len())
                        .header(CONTENT_RANGE, self.content_range);
                    if let Some(etag) = self.retry_etag {
                        response = response.header(http::header::ETAG, etag);
                    }
                    response
                        .body(HttpResponseBody::from(Bytes::from_static(self.retry_body)))
                        .unwrap()
                }
                _ => panic!("unexpected invalid retry request {request}"),
            };
            Ok(response)
        }
    }

    #[async_trait]
    impl GetClient for StaticBodyClient {
        const STORE: &'static str = "static body";
        const HEADER_CONFIG: HeaderConfig = CFG;

        fn retry_config(&self) -> &RetryConfig {
            &self.retry
        }

        async fn get_request(
            &self,
            _ctx: &mut RetryContext,
            _path: &Path,
            options: GetOptions,
        ) -> Result<HttpResponse> {
            assert_eq!(self.requests.fetch_add(1, Ordering::Relaxed), 0);
            assert!(options.range.is_none());
            let mut response =
                http::Response::builder().header(CONTENT_LENGTH, self.declared_length);
            if let Some(etag) = self.etag {
                response = response.header(http::header::ETAG, etag);
            }
            Ok(response
                .body(HttpResponseBody::from(Bytes::from_static(self.body)))
                .unwrap())
        }
    }

    #[async_trait]
    impl GetClient for ErrorBodyClient {
        const STORE: &'static str = "error body";
        const HEADER_CONFIG: HeaderConfig = CFG;

        fn retry_config(&self) -> &RetryConfig {
            &self.retry
        }

        async fn get_request(
            &self,
            _ctx: &mut RetryContext,
            _path: &Path,
            options: GetOptions,
        ) -> Result<HttpResponse> {
            assert!(options.range.is_none());
            let error = HttpError::new(
                HttpErrorKind::Interrupted,
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "truncated"),
            );
            let stream = futures_util::stream::iter([Err(error)]);
            let body = http_body_util::StreamBody::new(stream);
            Ok(http::Response::builder()
                .header(CONTENT_LENGTH, 10)
                .header(http::header::ETAG, "\"abc\"")
                .body(HttpResponseBody::new(body))
                .unwrap())
        }
    }

    #[async_trait]
    impl GetClient for ExactThenErrorClient {
        const STORE: &'static str = "exact then error";
        const HEADER_CONFIG: HeaderConfig = CFG;

        fn retry_config(&self) -> &RetryConfig {
            &self.retry
        }

        async fn get_request(
            &self,
            _ctx: &mut RetryContext,
            _path: &Path,
            options: GetOptions,
        ) -> Result<HttpResponse> {
            assert_eq!(
                self.requests.fetch_add(1, Ordering::Relaxed),
                0,
                "a body error after the declared end must not be retried"
            );
            assert!(options.range.is_none());

            let error = HttpError::new(
                HttpErrorKind::Interrupted,
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "stream failed after end"),
            );
            let stream = futures_util::stream::iter([
                Ok(http_body::Frame::data(Bytes::from_static(b"hello"))),
                Err(error),
            ]);
            let body = http_body_util::StreamBody::new(stream);
            Ok(http::Response::builder()
                .header(CONTENT_LENGTH, 5)
                .header(http::header::ETAG, "\"abc\"")
                .body(HttpResponseBody::new(body))
                .unwrap())
        }
    }

    #[tokio::test]
    async fn retries_a_clean_eof_before_the_declared_body_length() {
        let client = Arc::new(CleanEofClient {
            requests: AtomicUsize::new(0),
            retry: RetryConfig {
                max_retries: 3,
                ..Default::default()
            },
        });

        let result = client
            .get_opts(&Path::from("test"), GetOptions::default())
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();

        assert_eq!(result.as_ref(), b"helloworld");
        assert_eq!(client.requests.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn truncated_body_is_not_retried_without_a_valid_strong_etag() {
        for etag in [
            None,
            Some("W/\"abc\""),
            Some("abc"),
            Some("\"abc\",\"other\""),
        ] {
            let client = Arc::new(NonStrongEofClient {
                requests: AtomicUsize::new(0),
                retry: RetryConfig {
                    max_retries: 3,
                    ..Default::default()
                },
                etag,
            });

            let error = client
                .get_opts(&Path::from("test"), GetOptions::default())
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap_err();

            assert!(
                matches!(
                    response_error(&error),
                    GetResponseError::StrongValidatorRequired { actual }
                        if actual.as_deref() == etag
                ),
                "unexpected error for ETag {etag:?}: {error:?}"
            );
            assert_eq!(client.requests.load(Ordering::Relaxed), 1);
        }
    }

    async fn invalid_retry_stream(
        status: StatusCode,
        content_range: &'static str,
        retry_body: &'static [u8],
    ) -> BoxStream<'static, Result<Bytes>> {
        Arc::new(InvalidRetryClient {
            requests: AtomicUsize::new(0),
            retry: RetryConfig {
                max_retries: 3,
                ..Default::default()
            },
            status,
            content_range,
            retry_etag: Some("\"abc\""),
            retry_body,
        })
        .get_opts(&Path::from("test"), GetOptions::default())
        .await
        .unwrap()
        .into_stream()
    }

    #[tokio::test]
    async fn resumed_response_requires_the_same_strong_validator() {
        for retry_etag in [None, Some("W/\"abc\""), Some("\"changed\"")] {
            let client = Arc::new(InvalidRetryClient {
                requests: AtomicUsize::new(0),
                retry: RetryConfig {
                    max_retries: 3,
                    ..Default::default()
                },
                status: StatusCode::PARTIAL_CONTENT,
                content_range: "bytes 5-9/10",
                retry_etag,
                retry_body: b"world",
            });
            let mut stream = client
                .get_opts(&Path::from("test"), GetOptions::default())
                .await
                .unwrap()
                .into_stream();

            assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"hello");
            let error = stream.next().await.unwrap().unwrap_err();
            assert!(matches!(
                response_error(&error),
                GetResponseError::ChangedValidator { expected, actual }
                    if expected == "\"abc\"" && actual.as_deref() == retry_etag
            ));
            assert_eq!(client.requests.load(Ordering::Relaxed), 2);
        }
    }

    #[tokio::test]
    async fn rejects_overlong_body_without_yielding_its_frame() {
        let client = Arc::new(StaticBodyClient {
            requests: AtomicUsize::new(0),
            retry: RetryConfig {
                max_retries: 0,
                ..Default::default()
            },
            declared_length: 4,
            body: b"hello",
            etag: Some("\"abc\""),
        });
        let mut stream = client
            .get_opts(&Path::from("test"), GetOptions::default())
            .await
            .unwrap()
            .into_stream();

        let error = stream.next().await.unwrap().unwrap_err();
        assert!(matches!(
            response_error(&error),
            GetResponseError::BodyTooLong {
                expected: 4,
                actual: 5
            }
        ));
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn reports_clean_truncation_after_retry_budget_is_exhausted() {
        let client = Arc::new(StaticBodyClient {
            requests: AtomicUsize::new(0),
            retry: RetryConfig {
                max_retries: 0,
                ..Default::default()
            },
            declared_length: 10,
            body: b"hello",
            etag: Some("\"abc\""),
        });
        let error = client
            .get_opts(&Path::from("test"), GetOptions::default())
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap_err();

        assert!(matches!(
            response_error(&error),
            GetResponseError::TruncatedBody {
                expected: 10,
                actual: 5
            }
        ));
    }

    #[tokio::test]
    async fn reports_body_error_as_truncation_after_retry_budget_is_exhausted() {
        let client = Arc::new(ErrorBodyClient {
            retry: RetryConfig {
                max_retries: 0,
                ..Default::default()
            },
        });
        let error = client
            .get_opts(&Path::from("test"), GetOptions::default())
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap_err();

        assert!(matches!(
            response_error(&error),
            GetResponseError::TruncatedBody {
                expected: 10,
                actual: 0
            }
        ));
    }

    #[tokio::test]
    async fn body_error_after_declared_end_does_not_request_an_empty_range() {
        let client = Arc::new(ExactThenErrorClient {
            requests: AtomicUsize::new(0),
            retry: RetryConfig {
                max_retries: 3,
                ..Default::default()
            },
        });
        let mut stream = client
            .get_opts(&Path::from("test"), GetOptions::default())
            .await
            .unwrap()
            .into_stream();

        assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"hello");
        let error = stream.next().await.unwrap().unwrap_err();
        assert!(matches!(
            error,
            crate::Error::Generic {
                store: "exact then error",
                ..
            }
        ));
        assert_eq!(client.requests.load(Ordering::Relaxed), 1);
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn retry_rejects_non_partial_response_before_resumed_bytes() {
        let mut stream = invalid_retry_stream(StatusCode::OK, "bytes 5-9/10", b"world").await;

        assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"hello");
        let error = stream.next().await.unwrap().unwrap_err();
        assert!(
            matches!(
                response_error(&error),
                GetResponseError::NonPartialResponse {
                    status: StatusCode::OK
                }
            ),
            "unexpected error: {error:?}"
        );
    }

    #[tokio::test]
    async fn retry_rejects_changed_representation_size_before_resumed_bytes() {
        let mut stream =
            invalid_retry_stream(StatusCode::PARTIAL_CONTENT, "bytes 5-9/20", b"world").await;

        assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"hello");
        let error = stream.next().await.unwrap().unwrap_err();
        assert!(
            matches!(
                response_error(&error),
                GetResponseError::ChangedObjectSize {
                    expected: 10,
                    actual: 20
                }
            ),
            "unexpected error: {error:?}"
        );
    }

    #[tokio::test]
    async fn retry_rejects_enclosing_range_before_resumed_bytes() {
        let mut stream =
            invalid_retry_stream(StatusCode::PARTIAL_CONTENT, "bytes 4-9/10", b"xworld").await;

        assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"hello");
        let error = stream.next().await.unwrap().unwrap_err();
        assert!(
            matches!(
                response_error(&error),
                GetResponseError::UnexpectedContentRange { expected, actual }
                    if expected == &(5..10) && actual == &(4..10)
            ),
            "unexpected error: {error:?}"
        );
    }

    #[tokio::test]
    async fn retry_rejects_partial_prefix_or_suffix_before_resumed_bytes() {
        for (content_range, retry_body, expected) in [
            ("bytes 5-7/10", b"wor".as_slice(), 5..8),
            ("bytes 7-9/10", b"rld".as_slice(), 7..10),
        ] {
            let mut stream =
                invalid_retry_stream(StatusCode::PARTIAL_CONTENT, content_range, retry_body).await;

            assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"hello");
            let error = stream.next().await.unwrap().unwrap_err();
            assert!(
                matches!(
                    response_error(&error),
                    GetResponseError::UnexpectedContentRange {
                        expected: requested,
                        actual
                    } if requested == &(5..10) && actual == &expected
                ),
                "unexpected error for {content_range}: {error:?}"
            );
        }
    }

    #[test]
    fn strong_etag_validation_follows_entity_tag_grammar() {
        assert!(is_strong_etag("\"\""));
        assert!(is_strong_etag("\"abc\""));
        assert!(!is_strong_etag("W/\"abc\""));
        assert!(!is_strong_etag("abc"));
        assert!(!is_strong_etag("\"abc"));
        assert!(!is_strong_etag("\"abc\",\"other\""));
        assert!(!is_strong_etag("\"abc def\""));
    }

    #[tokio::test]
    async fn test_get_range_meta() {
        let path = Path::from("test");

        let resp = make_response(12, StatusCode::OK, None, None);
        let (range, meta) = get_range_meta(CFG, &path, None, &resp).unwrap();
        assert_eq!(meta.size, 12);
        assert_eq!(range, 0..12);

        for content_range in [
            None,
            Some("bytes 5-9/10"),
            Some("bytes 0-9/10"),
            Some("bad"),
        ] {
            let resp = make_response(
                if content_range == Some("bytes 5-9/10") {
                    5
                } else {
                    10
                },
                StatusCode::PARTIAL_CONTENT,
                content_range,
                None,
            );
            let err = get_range_meta(CFG, &path, None, &resp).unwrap_err();
            assert!(matches!(
                metadata_response_error(&err),
                GetResponseError::UnsolicitedPartialResponse
            ));
        }

        let get_range = GetRange::from(2..3);

        let resp = make_response(1, StatusCode::PARTIAL_CONTENT, Some("bytes 2-2/12"), None);
        let (range, meta) = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap();
        assert_eq!(meta.size, 12);
        assert_eq!(range, 2..3);

        let resp = make_response(12, StatusCode::OK, None, None);
        let err = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap_err();
        assert!(matches!(
            metadata_response_error(&err),
            GetResponseError::NonPartialResponse {
                status: StatusCode::OK
            }
        ));

        let resp = make_response(2, StatusCode::PARTIAL_CONTENT, Some("bytes 2-3/12"), None);
        let err = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap_err();
        assert!(matches!(
            metadata_response_error(&err),
            GetResponseError::UnexpectedContentRange { expected, actual }
                if expected == &(2..3) && actual == &(2..4)
        ));

        let resp = make_response(12, StatusCode::PARTIAL_CONTENT, Some("bytes 2-2/*"), None);
        let err = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap_err();
        assert!(matches!(
            metadata_response_error(&err),
            GetResponseError::MalformedContentRange { actual }
                if actual.as_deref() == Some("bytes 2-2/*")
        ));

        let resp = make_response(12, StatusCode::PARTIAL_CONTENT, None, None);
        let err = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap_err();
        assert!(matches!(
            metadata_response_error(&err),
            GetResponseError::MissingContentRange
        ));

        let resp = make_response(2, StatusCode::PARTIAL_CONTENT, Some("bytes 0-1/2"), None);
        let err = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap_err();
        assert!(matches!(err, GetMetadataError::InvalidRangeRequest { .. }));

        let resp = make_response(4, StatusCode::PARTIAL_CONTENT, Some("bytes 2-5/6"), None);
        let (range, meta) = get_range_meta(CFG, &path, Some(&GetRange::Suffix(4)), &resp).unwrap();
        assert_eq!(meta.size, 6);
        assert_eq!(range, 2..6);

        let resp = make_response(2, StatusCode::PARTIAL_CONTENT, Some("bytes 2-3/6"), None);
        let err = get_range_meta(CFG, &path, Some(&GetRange::Suffix(4)), &resp).unwrap_err();
        assert!(matches!(
            metadata_response_error(&err),
            GetResponseError::UnexpectedContentRange { expected, actual }
                if expected == &(2..6) && actual == &(2..4)
        ));
    }

    #[test]
    fn test_get_range_meta_accepts_encoded_representation() {
        let path = Path::from("test");
        let get_range = GetRange::from(2..5);
        let resp = make_response(
            3,
            StatusCode::PARTIAL_CONTENT,
            Some("bytes 2-4/12"),
            Some(vec![("content-encoding", "gzip")]),
        );

        let (range, meta) = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap();
        let attributes = get_attributes(CFG, &resp.headers).unwrap();
        assert_eq!(range, 2..5);
        assert_eq!(meta.size, 12);
        assert_eq!(
            attributes.get(&Attribute::ContentEncoding),
            Some(&"gzip".into())
        );
    }

    #[test]
    fn test_get_range_meta_rejects_encoded_transforming_transport() {
        let path = Path::from("test");
        let get_range = GetRange::from(2..5);
        let resp = make_response(
            3,
            StatusCode::PARTIAL_CONTENT,
            Some("bytes 2-4/12"),
            Some(vec![("content-encoding", "gzip")]),
        );

        let err =
            get_range_meta_with_policy(CFG, &path, Some(&get_range), &resp, true).unwrap_err();
        assert!(matches!(
            metadata_response_error(&err),
            GetResponseError::EncodedRangeResponse { actual }
                if actual.as_deref() == Some("gzip")
        ));
    }

    #[test]
    fn test_get_range_meta_rejects_invalid_lengths() {
        let path = Path::from("test");
        let get_range = GetRange::from(2..5);
        let resp = make_response(2, StatusCode::PARTIAL_CONTENT, Some("bytes 2-4/12"), None);

        let err = get_range_meta(CFG, &path, Some(&get_range), &resp).unwrap_err();
        assert!(matches!(
            metadata_response_error(&err),
            GetResponseError::UnexpectedContentLength {
                expected: 3,
                actual: 2
            }
        ));

        assert!(ContentRange::from_str("bytes 4-2/12").is_none());
        assert!(ContentRange::from_str("bytes 2-12/12").is_none());
        assert!(
            ContentRange::from_str("bytes 2-18446744073709551615/18446744073709551615").is_none()
        );
    }

    #[test]
    fn range_response_header_failures_are_typed() {
        let path = Path::from("test");
        let requested = GetRange::from(2..5);

        let missing_length = http::Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_RANGE, "bytes 2-4/12")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        let error = get_range_meta(CFG, &path, Some(&requested), &missing_length).unwrap_err();
        assert!(matches!(
            metadata_response_error(&error),
            GetResponseError::MissingContentLength
        ));

        let invalid_length = http::Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_RANGE, "bytes 2-4/12")
            .header(CONTENT_LENGTH, "three")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        let error = get_range_meta(CFG, &path, Some(&requested), &invalid_length).unwrap_err();
        assert!(matches!(
            metadata_response_error(&error),
            GetResponseError::InvalidContentLength { actual }
                if actual.as_deref() == Some("three")
        ));

        for malformed in ["items 2-4/12", "bytes 2-4/*", "bytes 5-4/12"] {
            let response = make_response(3, StatusCode::PARTIAL_CONTENT, Some(malformed), None);
            let error = get_range_meta(CFG, &path, Some(&requested), &response).unwrap_err();
            assert!(matches!(
                metadata_response_error(&error),
                GetResponseError::MalformedContentRange { actual }
                    if actual.as_deref() == Some(malformed)
            ));
        }

        for actual in [0..3, 1..4, 3..6, 2..6] {
            let header = format!("bytes {}-{}/12", actual.start, actual.end - 1);
            let response = make_response(
                usize::try_from(actual.end - actual.start).unwrap(),
                StatusCode::PARTIAL_CONTENT,
                Some(&header),
                None,
            );
            let error = get_range_meta(CFG, &path, Some(&requested), &response).unwrap_err();
            assert!(matches!(
                metadata_response_error(&error),
                GetResponseError::UnexpectedContentRange {
                    expected,
                    actual: response_range
                } if expected == &(2..5) && response_range == &actual
            ));
        }
    }

    #[test]
    fn test_get_attributes() {
        let resp = make_response(
            12,
            StatusCode::OK,
            None,
            Some(vec![("x-test-meta-foo", "bar")]),
        );

        let attributes = get_attributes(CFG, &resp.headers).unwrap();
        assert_eq!(
            attributes.get(&Attribute::Metadata("foo".into())),
            Some(&"bar".into())
        );
    }
}
#[cfg(all(
    test,
    feature = "http-base",
    feature = "reqwest",
    not(target_arch = "wasm32")
))]
mod http_tests {
    use crate::client::mock_server::MockServer;
    use crate::client::{GetResponseError, HttpError, HttpErrorKind, HttpResponseBody};
    use crate::http::HttpBuilder;
    use crate::path::Path;
    use crate::{ClientOptions, ObjectStoreExt, RetryConfig};
    use bytes::Bytes;
    use futures_util::FutureExt;
    use http::header::{CONNECTION, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
    use http::{Response, StatusCode};
    use hyper::body::Frame;
    use std::pin::Pin;
    use std::task::{Context, Poll, ready};
    use std::time::Duration;

    #[derive(Debug, thiserror::Error)]
    #[error("ChunkedErr")]
    struct ChunkedErr {}

    /// A Body from a list of results
    ///
    /// Sleeps between each frame to avoid the HTTP Server coalescing the frames
    struct Chunked {
        chunks: std::vec::IntoIter<Result<Bytes, ()>>,
        sleep: Option<Pin<Box<tokio::time::Sleep>>>,
    }

    impl Chunked {
        fn new(v: Vec<Result<Bytes, ()>>) -> Self {
            Self {
                chunks: v.into_iter(),
                sleep: None,
            }
        }
    }

    impl hyper::body::Body for Chunked {
        type Data = Bytes;
        type Error = HttpError;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
            if let Some(sleep) = &mut self.sleep {
                ready!(sleep.poll_unpin(cx));
                self.sleep = None;
            }

            Poll::Ready(match self.chunks.next() {
                None => None,
                Some(Ok(b)) => {
                    self.sleep = Some(Box::pin(tokio::time::sleep(Duration::from_millis(1))));
                    Some(Ok(Frame::data(b)))
                }
                Some(Err(_)) => Some(Err(HttpError::new(HttpErrorKind::Unknown, ChunkedErr {}))),
            })
        }
    }

    impl From<Chunked> for HttpResponseBody {
        fn from(value: Chunked) -> Self {
            Self::new(value)
        }
    }

    #[cfg(feature = "reqwest")]
    #[tokio::test]
    async fn test_stream_retry() {
        let mock = MockServer::new().await;
        let retry = RetryConfig {
            backoff: Default::default(),
            max_retries: 3,
            retry_timeout: Duration::from_secs(1000),
        };

        let options = ClientOptions::new().with_allow_http(true);
        let store = HttpBuilder::new()
            .with_client_options(options)
            .with_retry(retry)
            .with_url(mock.url())
            .build()
            .unwrap();

        let path = Path::from("test");

        // Test basic
        let resp = Response::builder()
            .header(CONTENT_LENGTH, 11)
            .header(ETAG, "123")
            .body("Hello World".to_string())
            .unwrap();

        mock.push(resp);

        let b = store.get(&path).await.unwrap().bytes().await.unwrap();
        assert_eq!(b.as_ref(), b"Hello World");

        // Test basic with range
        let resp = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_LENGTH, 4)
            .header(ETAG, "123")
            .header(CONTENT_RANGE, "bytes 1-4/11")
            .body("ello".to_string())
            .unwrap();

        mock.push(resp);

        let b = store.get_range(&path, 1..5).await.unwrap();
        assert_eq!(b.as_ref(), b"ello");

        // NOTE: if debug_assertions is true, hyper panics with response content length header
        // value does not match the length of response body.
        if !cfg!(debug_assertions) {
            // Test retry if a response body is incomplete.
            mock.push(
                Response::builder()
                    .header(CONTENT_LENGTH, 12)
                    .header(ETAG, "\"123\"")
                    // connection: close disables keep alive
                    .header(CONNECTION, "close")
                    .body("Hello".to_string())
                    .unwrap(),
            );

            mock.push_fn(|req| {
                assert_eq!(
                    req.headers().get(RANGE).unwrap().to_str().unwrap(),
                    "bytes=5-11"
                );

                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(CONTENT_LENGTH, 7)
                    .header(ETAG, "\"123\"")
                    .header(CONTENT_RANGE, "bytes 5-11/12")
                    .body(" World!".to_string())
                    .unwrap()
            });

            let ret = store.get(&path).await.unwrap().bytes().await.unwrap();
            assert_eq!(ret.as_ref(), b"Hello World!");

            // Test retry if a get range response body is incomplete.
            mock.push(
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(CONTENT_LENGTH, 5)
                    .header(CONNECTION, "close")
                    .header(ETAG, "\"123\"")
                    .header(CONTENT_RANGE, "bytes 6-10/12")
                    .body("Wo".to_string())
                    .unwrap(),
            );

            mock.push_fn(|req| {
                assert_eq!(
                    req.headers().get(RANGE).unwrap().to_str().unwrap(),
                    "bytes=8-10"
                );

                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(CONTENT_LENGTH, 3)
                    .header(ETAG, "\"123\"")
                    .header(CONTENT_RANGE, "bytes 8-10/12")
                    .body("rld".to_string())
                    .unwrap()
            });

            let ret = store.get_range(&path, 6..11).await.unwrap();
            assert_eq!(ret.as_ref(), b"World");
        }

        // Should retry with range
        mock.push(
            Response::builder()
                .header(CONTENT_LENGTH, 10)
                .header(ETAG, "\"123\"")
                .body(Chunked::new(vec![
                    Ok(Bytes::from_static(b"banana")),
                    Err(()),
                ]))
                .unwrap(),
        );

        mock.push_fn(|req| {
            assert_eq!(
                req.headers().get(RANGE).unwrap().to_str().unwrap(),
                "bytes=6-9"
            );
            assert_eq!(req.headers().get(IF_RANGE).unwrap(), "\"123\"");

            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_LENGTH, 4)
                .header(ETAG, "\"123\"")
                .header(CONTENT_RANGE, "bytes 6-9/10")
                .body("1234".to_string())
                .unwrap()
        });

        let ret = store.get(&path).await.unwrap().bytes().await.unwrap();
        assert_eq!(ret.as_ref(), b"banana1234");

        // Should retry multiple times
        mock.push(
            Response::builder()
                .header(CONTENT_LENGTH, 20)
                .header(ETAG, "\"foo\"")
                .body(Chunked::new(vec![
                    Ok(Bytes::from_static(b"hello")),
                    Err(()),
                ]))
                .unwrap(),
        );

        mock.push_fn(|req| {
            assert_eq!(
                req.headers().get(RANGE).unwrap().to_str().unwrap(),
                "bytes=5-19"
            );
            assert_eq!(req.headers().get(IF_RANGE).unwrap(), "\"foo\"");

            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_LENGTH, 15)
                .header(ETAG, "\"foo\"")
                .header(CONTENT_RANGE, "bytes 5-19/20")
                .body(Chunked::new(vec![Ok(Bytes::from_static(b"baz")), Err(())]))
                .unwrap()
        });

        mock.push_fn::<_, String>(|req| {
            assert_eq!(
                req.headers().get(RANGE).unwrap().to_str().unwrap(),
                "bytes=8-19"
            );
            assert_eq!(req.headers().get(IF_RANGE).unwrap(), "\"foo\"");
            Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body("ignored".to_string())
                .unwrap()
        });

        mock.push_fn(|req| {
            assert_eq!(
                req.headers().get(RANGE).unwrap().to_str().unwrap(),
                "bytes=8-19"
            );
            assert_eq!(req.headers().get(IF_RANGE).unwrap(), "\"foo\"");

            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_LENGTH, 12)
                .header(ETAG, "\"foo\"")
                .header(CONTENT_RANGE, "bytes 8-19/20")
                .body("123456789012".to_string())
                .unwrap()
        });

        let ret = store.get(&path).await.unwrap().bytes().await.unwrap();
        assert_eq!(ret.as_ref(), b"hellobaz123456789012");

        // Should abort if etag doesn't match
        mock.push(
            Response::builder()
                .header(CONTENT_LENGTH, 12)
                .header(ETAG, "\"foo\"")
                .body(Chunked::new(vec![Ok(Bytes::from_static(b"test")), Err(())]))
                .unwrap(),
        );

        mock.push_fn(|req| {
            assert_eq!(
                req.headers().get(RANGE).unwrap().to_str().unwrap(),
                "bytes=4-11"
            );
            assert_eq!(req.headers().get(IF_RANGE).unwrap(), "\"foo\"");

            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_LENGTH, 7)
                .header(ETAG, "\"baz\"")
                .header(CONTENT_RANGE, "bytes 4-11/12")
                .body("1234567".to_string())
                .unwrap()
        });

        let err = store.get(&path).await.unwrap().bytes().await.unwrap_err();
        assert!(matches!(
            err,
            crate::Error::InvalidGetResponse { source, .. }
                if matches!(
                    source.as_ref(),
                    GetResponseError::ChangedValidator { expected, actual }
                        if expected == "\"foo\"" && actual.as_deref() == Some("\"baz\"")
                )
        ));
    }
    #[tokio::test]
    async fn test_retry_validates_content_range_and_sends_if_range() {
        let mock = MockServer::new().await;
        let retry = RetryConfig {
            backoff: Default::default(),
            max_retries: 3,
            retry_timeout: Duration::from_secs(1000),
        };

        let options = ClientOptions::new().with_allow_http(true);
        let store = HttpBuilder::new()
            .with_client_options(options)
            .with_retry(retry)
            .with_url(mock.url())
            .build()
            .unwrap();
        let path = Path::from("test");

        mock.push(
            Response::builder()
                .header(CONTENT_LENGTH, 10)
                .header(ETAG, "\"abc\"")
                .body(Chunked::new(vec![
                    Ok(Bytes::from_static(b"hello")),
                    Err(()),
                ]))
                .unwrap(),
        );

        mock.push_fn(|req| {
            assert_eq!(req.headers().get(RANGE).unwrap(), "bytes=5-9");
            assert_eq!(req.headers().get(IF_RANGE).unwrap(), "\"abc\"");

            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_LENGTH, 5)
                .header(ETAG, "\"abc\"")
                .header(CONTENT_RANGE, "bytes 5-9/10")
                .body("world".to_string())
                .unwrap()
        });

        let result = store.get(&path).await.unwrap().bytes().await.unwrap();
        assert_eq!(result.as_ref(), b"helloworld");
    }
}
