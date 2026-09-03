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

use std::time::Duration;

#[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
pub(crate) struct BrowserSleep {
    receiver: futures_channel::oneshot::Receiver<()>,
    abort: futures_util::future::AbortHandle,
}

#[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
impl std::future::Future for BrowserSleep {
    type Output = ();

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        match std::pin::Pin::new(&mut self.receiver).poll(cx) {
            std::task::Poll::Ready(_) => std::task::Poll::Ready(()),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

#[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
impl Drop for BrowserSleep {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

#[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
pub(crate) fn browser_sleep(duration: Duration) -> BrowserSleep {
    use futures_util::future::{AbortHandle, Abortable};

    let (sender, receiver) = futures_channel::oneshot::channel();
    let (abort, registration) = AbortHandle::new_pair();
    wasm_bindgen_futures::spawn_local(async move {
        let timer = async move {
            let mut millis = duration.as_millis().max(1);
            while millis != 0 {
                let next = millis.min(i32::MAX as u128) as u32;
                gloo_timers::future::TimeoutFuture::new(next).await;
                millis -= u128::from(next);
            }
        };
        if Abortable::new(timer, registration).await.is_ok() {
            let _ = sender.send(());
        }
    });
    BrowserSleep { receiver, abort }
}

#[derive(Debug, thiserror::Error)]
#[error(
    "delayed retry requires a native Tokio timer or the explicit browser `web` host capability"
)]
pub(crate) struct RetryRuntimeError;

pub(crate) struct RetryRuntime {
    inner: RuntimeInner,
}

enum RuntimeInner {
    #[cfg(all(
        any(feature = "tokio", test),
        not(all(target_arch = "wasm32", target_os = "unknown"))
    ))]
    Native(std::time::Instant),
    #[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
    Web(web_time::Instant),
    Unsupported,
}

impl RetryRuntime {
    pub(crate) fn new() -> Self {
        #[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
        {
            return Self {
                inner: RuntimeInner::Web(web_time::Instant::now()),
            };
        }

        #[cfg(all(
            any(feature = "tokio", test),
            not(all(target_arch = "wasm32", target_os = "unknown"))
        ))]
        {
            return Self {
                inner: RuntimeInner::Native(std::time::Instant::now()),
            };
        }

        #[allow(unreachable_code)]
        Self {
            inner: RuntimeInner::Unsupported,
        }
    }

    pub(crate) fn elapsed(&self) -> Duration {
        match &self.inner {
            #[cfg(all(
                any(feature = "tokio", test),
                not(all(target_arch = "wasm32", target_os = "unknown"))
            ))]
            RuntimeInner::Native(start) => start.elapsed(),
            #[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
            RuntimeInner::Web(start) => start.elapsed(),
            RuntimeInner::Unsupported => Duration::ZERO,
        }
    }

    pub(crate) async fn sleep(&self, duration: Duration) -> Result<(), RetryRuntimeError> {
        let _ = duration;
        match &self.inner {
            #[cfg(all(
                any(feature = "tokio", test),
                not(all(target_arch = "wasm32", target_os = "unknown"))
            ))]
            RuntimeInner::Native(_) => {
                tokio::time::sleep(duration).await;
                Ok(())
            }
            #[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
            RuntimeInner::Web(_) => {
                browser_sleep(duration).await;
                Ok(())
            }
            RuntimeInner::Unsupported => Err(RetryRuntimeError),
        }
    }
}

#[cfg(all(
    test,
    not(any(
        all(
            any(feature = "tokio", test),
            not(all(target_arch = "wasm32", target_os = "unknown"))
        ),
        all(feature = "web", target_arch = "wasm32", target_os = "unknown")
    ))
))]
mod tests {
    use super::*;

    #[test]
    fn host_neutral_runtime_rejects_delayed_retry() {
        let runtime = RetryRuntime::new();
        let error = futures_executor::block_on(runtime.sleep(Duration::from_millis(1)))
            .expect_err("host-neutral delayed retry unexpectedly succeeded");
        assert!(error.to_string().contains("delayed retry requires"));
    }
}
