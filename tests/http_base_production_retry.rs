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

use async_trait::async_trait;
use object_store::client::{
    HttpClient, HttpConnector, HttpError, HttpRequest, HttpResponse, HttpService,
};
use object_store::http::HttpBuilder;
use object_store::path::Path;
use object_store::{BackoffConfig, ClientOptions, Error, ObjectStore, ObjectStoreExt, RetryConfig};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[derive(Debug, Clone)]
struct RecordingConnector {
    calls: Arc<AtomicUsize>,
    status: http::StatusCode,
}

#[derive(Debug)]
struct RecordingService {
    calls: Arc<AtomicUsize>,
    status: http::StatusCode,
}

#[async_trait]
impl HttpService for RecordingService {
    async fn call(&self, _request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let body = if self.status.is_success() {
            "production-http-base"
        } else {
            "retryable"
        };
        Ok(http::Response::builder()
            .status(self.status)
            .header(http::header::CONTENT_LENGTH, body.len())
            .body(body.to_string().into())
            .unwrap())
    }
}

impl HttpConnector for RecordingConnector {
    fn connect(&self, _options: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(RecordingService {
            calls: Arc::clone(&self.calls),
            status: self.status,
        }))
    }
}

fn retry(max_retries: usize) -> RetryConfig {
    RetryConfig {
        // Exercise delayed retry using a non-degenerate jitter interval.
        backoff: BackoffConfig {
            init_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(20),
            base: 2.0,
        },
        max_retries,
        retry_timeout: Duration::from_secs(1),
    }
}

fn store(status: http::StatusCode, max_retries: usize) -> (impl ObjectStore, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let store = HttpBuilder::new()
        .with_url("https://example.invalid")
        .with_http_connector(RecordingConnector {
            calls: Arc::clone(&calls),
            status,
        })
        .with_retry(retry(max_retries))
        .build()
        .unwrap();
    (store, calls)
}

#[tokio::test]
async fn successful_custom_service_uses_bare_http_base() {
    let (store, calls) = store(http::StatusCode::OK, 2);
    let bytes = store
        .get(&Path::from("object"))
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes, "production-http-base");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn delayed_retry_requires_an_explicit_timer_capability() {
    let (store, calls) = store(http::StatusCode::SERVICE_UNAVAILABLE, 2);
    let error = store.get(&Path::from("object")).await.unwrap_err();
    if cfg!(feature = "tokio") {
        assert!(!matches!(error, Error::NotSupported { .. }), "{error:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    } else {
        assert!(matches!(error, Error::NotSupported { .. }), "{error:?}");
        assert!(error.to_string().contains("delayed retry requires"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn disabled_retries_return_the_original_response_error() {
    let (store, calls) = store(http::StatusCode::SERVICE_UNAVAILABLE, 0);
    let error = store.get(&Path::from("object")).await.unwrap_err();
    assert!(!matches!(error, Error::NotSupported { .. }), "{error:?}");
    assert!(error.to_string().contains("503 Service Unavailable"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
