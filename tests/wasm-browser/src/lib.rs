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

use futures_util::StreamExt;
use futures_util::future::{Either, select};
use gloo_timers::future::TimeoutFuture;
use object_store::client::{GetResponseError, HttpError, HttpErrorKind};
use object_store::http::{HttpBuilder, HttpStore};
use object_store::path::Path;
use object_store::{
    BackoffConfig, ClientOptions, Error, GetOptions, GetRange, GetResultPayload, ObjectStore,
    ObjectStoreExt, RetryConfig,
};
use std::error::Error as StdError;
use std::time::Duration;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = globalThis, js_name = __objectStoreBeforeStrictDispatch)]
    fn before_strict_dispatch();
}

fn retry_config(backoff_ms: u64) -> RetryConfig {
    RetryConfig {
        backoff: BackoffConfig {
            init_backoff: Duration::from_millis(backoff_ms),
            max_backoff: Duration::from_millis(backoff_ms),
            base: 1.,
        },
        max_retries: 2,
        retry_timeout: Duration::from_secs(10),
    }
}

fn store(base_url: &str, backoff_ms: u64) -> Result<HttpStore, Error> {
    HttpBuilder::new()
        .with_url(base_url)
        .with_client_options(ClientOptions::new().with_allow_http(true))
        .with_retry(retry_config(backoff_ms))
        .build()
}

fn strict_store(base_url: &str, backoff_ms: u64) -> Result<HttpStore, Error> {
    HttpBuilder::new()
        .with_url(base_url)
        .with_client_options(ClientOptions::new())
        .with_retry(retry_config(backoff_ms))
        .build()
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

fn invalid_response(error: Error) -> Result<Box<GetResponseError>, JsValue> {
    match error {
        Error::InvalidGetResponse { source, .. } => Ok(source),
        error => Err(js_error(format!(
            "expected InvalidGetResponse, got {error:?}"
        ))),
    }
}

fn has_http_error_kind(error: &(dyn StdError + 'static), kind: HttpErrorKind) -> bool {
    let mut current = Some(error);
    while let Some(source) = current {
        if source
            .downcast_ref::<HttpError>()
            .is_some_and(|error| error.kind() == kind)
        {
            return true;
        }
        current = source.source();
    }
    false
}

async fn configured_timeout(base_url: &str, case: &str) -> Result<String, JsValue> {
    let retry = RetryConfig {
        max_retries: 0,
        ..retry_config(20)
    };
    let store = HttpBuilder::new()
        .with_url(base_url)
        .with_client_options(
            ClientOptions::new()
                .with_allow_http(true)
                .with_timeout(Duration::from_millis(50)),
        )
        .with_retry(retry)
        .build()
        .map_err(js_error)?;
    let expected_range = if case == "timeout-mid-body" {
        0..131_072
    } else {
        0..10
    };
    let request = Box::pin(async {
        store
            .get_opts(
                &Path::from(case),
                GetOptions::new().with_range(Some(GetRange::Bounded(expected_range))),
            )
            .await?
            .bytes()
            .await
    });
    let harness_deadline = Box::pin(TimeoutFuture::new(500));
    let error = match select(request, harness_deadline).await {
        Either::Left((result, _)) => result.expect_err("configured timeout case must fail"),
        Either::Right(((), pending)) => {
            drop(pending);
            return Err(js_error(format!(
                "configured timeout did not terminate {case}"
            )));
        }
    };
    if !has_http_error_kind(&error, HttpErrorKind::Timeout) {
        return Err(js_error(format!(
            "configured timeout returned the wrong error for {case}: {error:?}"
        )));
    }
    TimeoutFuture::new(100).await;
    Ok(format!("timeout:{case}"))
}

async fn ranged_bytes(base_url: &str, case: &str) -> Result<Vec<u8>, Error> {
    let store = store(base_url, 20)?;
    store
        .get_opts(
            &Path::from(case),
            GetOptions::new().with_range(Some(GetRange::Bounded(0..10))),
        )
        .await?
        .bytes()
        .await
        .map(|bytes| bytes.to_vec())
}

async fn expect_response_error(base_url: &str, case: &str) -> Result<String, JsValue> {
    let error = ranged_bytes(base_url, case)
        .await
        .expect_err("protocol case must fail");
    let error = invalid_response(error)?;
    let expected = match case {
        "missing-etag" | "weak-etag" => {
            matches!(*error, GetResponseError::StrongValidatorRequired { .. })
        }
        "changed-etag" | "missing-resume-etag" | "weak-resume-etag" => {
            matches!(*error, GetResponseError::ChangedValidator { .. })
        }
        "resume-200" => matches!(*error, GetResponseError::NonPartialResponse { .. }),
        "shifted-range" | "enclosing-range" => {
            matches!(*error, GetResponseError::UnexpectedContentRange { .. })
        }
        "changed-size" => matches!(*error, GetResponseError::ChangedObjectSize { .. }),
        "missing-content-range" => matches!(*error, GetResponseError::MissingContentRange),
        "malformed-content-range" => {
            matches!(*error, GetResponseError::MalformedContentRange { .. })
        }
        "wrong-content-length" => {
            matches!(*error, GetResponseError::UnexpectedContentLength { .. })
        }
        "encoded-response" => matches!(*error, GetResponseError::EncodedRangeResponse { .. }),
        "truncated-exhausted" => matches!(*error, GetResponseError::TruncatedBody { .. }),
        _ => false,
    };
    if expected {
        Ok(format!("typed:{case}"))
    } else {
        Err(js_error(format!("wrong typed error for {case}: {error:?}")))
    }
}

async fn expect_full_get_encoding_error(base_url: &str) -> Result<String, JsValue> {
    let store = store(base_url, 20).map_err(js_error)?;
    let error = store
        .get(&Path::from("encoded-full-response"))
        .await
        .expect_err("encoded browser full GET must fail before exposing its body");
    let error = invalid_response(error)?;
    if matches!(
        *error,
        GetResponseError::EncodedRangeResponse { ref actual }
            if actual.as_deref() == Some("gzip")
    ) {
        Ok("typed:encoded-full-response".into())
    } else {
        Err(js_error(format!(
            "wrong typed error for encoded-full-response: {error:?}"
        )))
    }
}

async fn expect_unsolicited_partial(base_url: &str, case: &str) -> Result<String, JsValue> {
    let store = store(base_url, 20).map_err(js_error)?;
    let error = store
        .get(&Path::from(case))
        .await
        .expect_err("an unsolicited 206 response must fail before exposing its body");
    let error = invalid_response(error)?;
    if matches!(*error, GetResponseError::UnsolicitedPartialResponse) {
        Ok(format!("typed:{case}"))
    } else {
        Err(js_error(format!(
            "wrong typed error for unsolicited 206 response: {error:?}"
        )))
    }
}

async fn expect_transport_policy_error(base_url: &str, case: &str) -> Result<String, JsValue> {
    let store = strict_store(base_url, 20).map_err(js_error)?;
    let error = store
        .get(&Path::from(case))
        .await
        .expect_err("strict browser transport policy must reject this request");
    if has_http_error_kind(&error, HttpErrorKind::Policy) {
        Ok(format!("policy:{case}"))
    } else {
        Err(js_error(format!(
            "browser transport policy returned the wrong error for {case}: {error:?}"
        )))
    }
}

fn is_strict_fetch_policy_error(error: &Error) -> bool {
    error
        .to_string()
        .contains("strict browser Fetch redirect-policy enforcement")
}

async fn expect_strict_fetch_install_failure(base_url: &str) -> Result<String, JsValue> {
    for _ in 0..2 {
        match strict_store(base_url, 20) {
            Err(error) if is_strict_fetch_policy_error(&error) => {}
            Err(error) => {
                return Err(js_error(format!(
                    "strict Fetch installation returned the wrong error: {error:?}"
                )));
            }
            Ok(store) => {
                let result = store.get(&Path::from("redirect-https")).await;
                return Err(js_error(format!(
                    "strict Fetch installation unexpectedly built a connector: {result:?}"
                )));
            }
        }
    }
    Ok("policy:fetch-install-failure".into())
}

async fn strict_fetch_positive_controls(base_url: &str) -> Result<String, JsValue> {
    let store = strict_store(base_url, 20).map_err(js_error)?;
    for _ in 0..2 {
        let bytes = store
            .get(&Path::from("strict-direct-https"))
            .await
            .map_err(js_error)?
            .bytes()
            .await
            .map_err(js_error)?;
        if bytes.as_ref() != b"helloworld" {
            return Err(js_error(format!(
                "wrong strict direct HTTPS bytes: {bytes:?}"
            )));
        }
    }
    let error = store
        .get(&Path::from("redirect-https"))
        .await
        .expect_err("owned strict Fetch must reject redirects");
    if !has_http_error_kind(&error, HttpErrorKind::Policy) {
        return Err(js_error(format!(
            "owned strict Fetch returned the wrong redirect error: {error:?}"
        )));
    }
    Ok("policy:strict-owned-multiple".into())
}

async fn install_strict_fetch(base_url: &str) -> Result<String, JsValue> {
    let store = strict_store(base_url, 20).map_err(js_error)?;
    let bytes = store
        .get(&Path::from("strict-direct-https"))
        .await
        .map_err(js_error)?
        .bytes()
        .await
        .map_err(js_error)?;
    if bytes.as_ref() == b"helloworld" {
        Ok("installed:strict-fetch".into())
    } else {
        Err(js_error(format!(
            "wrong strict Fetch installation bytes: {bytes:?}"
        )))
    }
}

async fn expect_strict_fetch_ownership_loss(base_url: &str) -> Result<String, JsValue> {
    let store = strict_store(base_url, 20).map_err(js_error)?;
    let bytes = store
        .get(&Path::from("strict-direct-https"))
        .await
        .map_err(js_error)?
        .bytes()
        .await
        .map_err(js_error)?;
    if bytes.as_ref() != b"helloworld" {
        return Err(js_error(format!(
            "wrong strict ownership setup bytes: {bytes:?}"
        )));
    }

    before_strict_dispatch();
    let error = store
        .get(&Path::from("redirect-https"))
        .await
        .expect_err("strict request must fail after Fetch ownership is lost");
    if !has_http_error_kind(&error, HttpErrorKind::Policy) {
        return Err(js_error(format!(
            "Fetch ownership loss returned the wrong error: {error:?}"
        )));
    }
    match strict_store(base_url, 20) {
        Err(error) if is_strict_fetch_policy_error(&error) => {}
        Err(error) => {
            return Err(js_error(format!(
                "poisoned strict Fetch returned the wrong error: {error:?}"
            )));
        }
        Ok(_) => {
            return Err(js_error(
                "strict Fetch state was not poisoned after ownership loss",
            ));
        }
    }
    Ok("policy:fetch-ownership-lost".into())
}

async fn allow_http_redirect_succeeds(base_url: &str) -> Result<String, JsValue> {
    let store = store(base_url, 20).map_err(js_error)?;
    let bytes = store
        .get(&Path::from("redirect-https"))
        .await
        .map_err(js_error)?
        .bytes()
        .await
        .map_err(js_error)?;
    if bytes.as_ref() == b"helloworld" {
        Ok("bytes:allow-http-redirect".into())
    } else {
        Err(js_error(format!(
            "wrong allow-http redirect bytes: {bytes:?}"
        )))
    }
}

async fn allow_http_succeeds(base_url: &str) -> Result<String, JsValue> {
    let store = store(base_url, 20).map_err(js_error)?;
    let bytes = store
        .get(&Path::from("read-timeout-cleared"))
        .await
        .map_err(js_error)?
        .bytes()
        .await
        .map_err(js_error)?;
    if bytes.as_ref() == b"helloworld" {
        Ok("bytes:allow-http".into())
    } else {
        Err(js_error(format!("wrong allow-http bytes: {bytes:?}")))
    }
}

fn explicit_connect_timeout_is_unsupported(base_url: &str) -> Result<String, JsValue> {
    let result = HttpBuilder::new()
        .with_url(base_url)
        .with_client_options(
            ClientOptions::new()
                .with_allow_http(true)
                .with_connect_timeout(Duration::from_millis(50)),
        )
        .build();
    match result {
        Err(Error::NotSupported { source }) if source.to_string().contains("connect timeout") => {
            Ok("unsupported:connect-timeout".into())
        }
        Err(error) => Err(js_error(format!(
            "explicit browser connect timeout returned the wrong error: {error:?}"
        ))),
        Ok(_) => Err(js_error(
            "explicit browser connect timeout unexpectedly built a connector",
        )),
    }
}

async fn disabled_overall_timeout_allows_delayed_headers(
    base_url: &str,
) -> Result<String, JsValue> {
    let retry = RetryConfig {
        max_retries: 0,
        ..retry_config(20)
    };
    let store = HttpBuilder::new()
        .with_url(base_url)
        .with_client_options(
            ClientOptions::new()
                .with_allow_http(true)
                .with_timeout_disabled(),
        )
        .with_retry(retry)
        .build()
        .map_err(js_error)?;
    let bytes = store
        .get(&Path::from("disabled-overall-delayed-headers"))
        .await
        .map_err(js_error)?
        .bytes()
        .await
        .map_err(js_error)?;
    if bytes.as_ref() == b"helloworld" {
        Ok("bytes:disabled-overall-delayed-headers".into())
    } else {
        Err(js_error(format!("wrong delayed response bytes: {bytes:?}")))
    }
}

async fn read_timeout_cleared(base_url: &str) -> Result<String, JsValue> {
    let store = HttpBuilder::new()
        .with_url(base_url)
        .with_client_options(
            ClientOptions::new()
                .with_allow_http(true)
                .with_timeout_disabled()
                .with_read_timeout(Duration::from_secs(2)),
        )
        .with_retry(retry_config(20))
        .build()
        .map_err(js_error)?;
    store
        .get(&Path::from("read-timeout-cleared"))
        .await
        .map_err(js_error)?
        .bytes()
        .await
        .map_err(js_error)?;
    Ok("bytes:read-timeout-cleared".into())
}

async fn cancel_before_headers(base_url: &str) -> Result<String, JsValue> {
    let store = store(base_url, 20).map_err(js_error)?;
    let path = Path::from("cancel-before-headers");
    let request = Box::pin(store.get_opts(
        &path,
        GetOptions::new().with_range(Some(GetRange::Bounded(0..10))),
    ));
    let timeout = Box::pin(TimeoutFuture::new(75));
    match select(request, timeout).await {
        Either::Left((result, _)) => {
            return Err(js_error(format!(
                "request completed before cancellation: {result:?}"
            )));
        }
        Either::Right(((), pending)) => drop(pending),
    }
    TimeoutFuture::new(300).await;
    Ok("cancelled-before-headers".into())
}

async fn cancel_mid_body(base_url: &str) -> Result<String, JsValue> {
    let store = store(base_url, 20).map_err(js_error)?;
    let result = store
        .get_opts(
            &Path::from("cancel-mid-body"),
            GetOptions::new().with_range(Some(GetRange::Bounded(0..131_072))),
        )
        .await
        .map_err(js_error)?;
    let GetResultPayload::Stream(mut stream) = result.payload;
    let first = stream
        .next()
        .await
        .ok_or_else(|| js_error("body ended before first chunk"))?
        .map_err(js_error)?;
    if first.is_empty() || first.len() >= 131_072 {
        return Err(js_error("browser did not expose a partial body chunk"));
    }
    drop(stream);
    TimeoutFuture::new(300).await;
    Ok("cancelled-mid-body".into())
}

async fn cancel_during_backoff(base_url: &str) -> Result<String, JsValue> {
    let store = store(base_url, 600).map_err(js_error)?;
    let path = Path::from("cancel-during-backoff");
    let request = Box::pin(store.get_opts(
        &path,
        GetOptions::new().with_range(Some(GetRange::Bounded(0..10))),
    ));
    let timeout = Box::pin(TimeoutFuture::new(100));
    match select(request, timeout).await {
        Either::Left((result, _)) => {
            return Err(js_error(format!(
                "request completed before backoff cancellation: {result:?}"
            )));
        }
        Either::Right(((), pending)) => drop(pending),
    }
    TimeoutFuture::new(750).await;
    Ok("cancelled-during-backoff".into())
}

/// Runs one deterministic browser qualification case.
#[wasm_bindgen]
pub async fn run_case(base_url: String, case: String) -> Result<String, JsValue> {
    match case.as_str() {
        "initial-success" | "transient-status" | "resume-success" => {
            let bytes = ranged_bytes(&base_url, &case).await.map_err(js_error)?;
            if bytes == b"helloworld" {
                Ok(format!("bytes:{case}"))
            } else {
                Err(js_error(format!("wrong bytes for {case}: {bytes:?}")))
            }
        }
        "cors-rejection" => match ranged_bytes(&base_url, &case).await {
            Ok(bytes) => Err(js_error(format!(
                "CORS rejection unexpectedly returned {bytes:?}"
            ))),
            Err(error) if has_http_error_kind(&error, HttpErrorKind::OpaqueTransport) => {
                Ok("opaque:cors-rejection".into())
            }
            Err(error) => Err(js_error(format!(
                "CORS rejection was not opaque transport: {error:?}"
            ))),
        },
        "cancel-before-headers" => cancel_before_headers(&base_url).await,
        "cancel-mid-body" => cancel_mid_body(&base_url).await,
        "cancel-during-backoff" => cancel_during_backoff(&base_url).await,
        "timeout-before-headers" | "timeout-mid-body" => {
            configured_timeout(&base_url, &case).await
        }
        "strict-direct-http" | "strict-other-scheme" | "redirect-http" | "redirect-https" => {
            expect_transport_policy_error(&base_url, &case).await
        }
        "fetch-install-non-writable" | "fetch-install-readback-mismatch" => {
            expect_strict_fetch_install_failure(&base_url).await
        }
        "fetch-ownership-loss" => expect_strict_fetch_ownership_loss(&base_url).await,
        "strict-owned-multiple" => strict_fetch_positive_controls(&base_url).await,
        "install-strict-fetch" => install_strict_fetch(&base_url).await,
        "allow-http" => allow_http_succeeds(&base_url).await,
        "allow-http-redirect" => allow_http_redirect_succeeds(&base_url).await,
        "explicit-connect-timeout" => explicit_connect_timeout_is_unsupported(&base_url),
        "disabled-overall-delayed-headers" => {
            disabled_overall_timeout_allows_delayed_headers(&base_url).await
        }
        "read-timeout-cleared" => read_timeout_cleared(&base_url).await,
        "unsolicited-partial" | "unsolicited-full" => {
            expect_unsolicited_partial(&base_url, &case).await
        }
        "encoded-full-response" => expect_full_get_encoding_error(&base_url).await,
        _ => expect_response_error(&base_url, &case).await,
    }
}
