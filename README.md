<!---
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Rust Object Store

A focused, easy to use, idiomatic, high performance, `async` object
store library for interacting with object stores.

Using this crate, the same binary and code can easily run in multiple
clouds and local test environments, via a simple runtime configuration
change. Supported object stores include:

* [AWS S3](https://aws.amazon.com/s3/)
* [Azure Blob Storage](https://azure.microsoft.com/en-us/services/storage/blobs/)
* [Google Cloud Storage](https://cloud.google.com/storage)
* Local files
* Memory
* [HTTP/WebDAV Storage](https://datatracker.ietf.org/doc/html/rfc2518)
* Custom implementations

Originally developed by [InfluxData](https://www.influxdata.com/) and later donated to [Apache Arrow](https://arrow.apache.org/).

See [docs.rs](https://docs.rs/object_store) for usage instructions

See [CONTRIBUTING.md] to learn how to contribute to this project.

[CONTRIBUTING.md]: https://github.com/apache/arrow-rs-object-store/blob/main/CONTRIBUTING.md

## Support for `wasm32-unknown-unknown` target

Browser HTTP GET and range reads are available on `wasm32-unknown-unknown`
through the browser's Fetch API. Select the browser host capabilities
explicitly and disable the default filesystem feature:

```
cargo build -p object_store --target wasm32-unknown-unknown \
  --no-default-features --features http-base,reqwest,web
```

This is the canonical browser profile. `http-base` owns target-neutral HTTP
types and retry policy, `reqwest` supplies the Fetch connector, and `web`
supplies JavaScript futures, timers, time, and jitter. It does not select
Tokio, Hyper, a native TLS implementation, or filesystem support. TLS is
provided by the browser.

With the default `ClientOptions` policy (`allow_http = false`), the built-in
browser connector accepts direct HTTPS requests only. Browser Fetch cannot
portably reveal a redirect destination before following it, so this strict
profile rejects every redirect before the next hop, including HTTPS-to-HTTPS
redirects. Set `allow_http = true` only when the application intentionally
accepts HTTP and Fetch's normal redirect behavior.

Browser Fetch also does not expose the end of DNS/TCP/TLS connection
establishment separately from response-header delivery. The browser default
therefore disables `connect_timeout`, and an explicitly configured connect
timeout is rejected as unsupported. Use the overall request timeout for a
browser deadline; read timeout behavior remains available for stalled bodies.

This is an intentional feature-level compatibility exception from upstream
object_store 0.14.1, where `http-base` reached shared cloud dependencies that
also enabled the object_store `tokio` feature. In this browser candidate,
`http-base` is host-neutral and no longer implicitly enables Tokio-owned
utilities. Consumers of `buffered`, `limit`, `throttle`, or other Tokio-owned
APIs must enable `tokio` explicitly.

The upstream-compatible default-feature build also compiles for this target:

```
cargo build -p object_store --target wasm32-unknown-unknown
```

This compatibility build retains the Tokio-owned public API surface. It is not
the canonical browser runtime profile and does not qualify filesystem or Tokio
writer behavior in browsers.

The `http` shorthand remains the batteries-included native profile. It is not
the browser profile because it also selects native runtime, TLS, and
cryptography capabilities. Browser writes, cloud-provider authentication, and
provider-specific behavior are not claimed by the profile above.

For a transport supplied by the application, use `http-base` without
`reqwest` and pass an [`HttpConnector`]. On a browser target, add `web` when
object_store should perform delayed retries; without `web`, delayed retry
fails closed instead of silently busy-waiting.

[`HttpConnector`]: https://docs.rs/object_store/latest/object_store/client/trait.HttpConnector.html

## Disabling `reqwest`

The `aws`, `azure`, `gcp`, and `http` features each bundle a [`reqwest`]-based HTTP transport. To target [`wasm32-wasip1`] (where `reqwest` does not compile) or otherwise supply your own HTTP client, build against the matching `*-base` feature instead:

```
cargo build -p object_store --no-default-features --features aws-base --target wasm32-wasip1
```

See [Disabling `reqwest`] in the crate docs for full details.

[`reqwest`]: https://crates.io/crates/reqwest
[`wasm32-wasip1`]: https://doc.rust-lang.org/rustc/platform-support/wasm32-wasip1.html
[Disabling `reqwest`]: https://docs.rs/object_store/latest/object_store/#disabling-reqwest

## Related Apache Crates

Here are several related crates in different repositories from other Apache projects.

| Crate                    | Description                                 | Documentation                           |
| ------------------------ | ------------------------------------------- | --------------------------------------- |
| [`object_store_opendal`] | Use [`opendal`] as [`object_store`] backend | [(README)][object_store_opendal-readme] |

[`object_store_opendal`]: https://crates.io/crates/object_store_opendal
[`opendal`]: https://crates.io/crates/opendal
[object_store_opendal-readme]: https://github.com/apache/opendal/blob/main/integrations/object_store/README.md

## Community Extensions

There following community maintained crates provide additional functionality for `object_store` and are NOT governed by the Apache Software Foundation. We list them below in the hope they may be useful, but they are not official Apache projects or endorsed by the Apache Arrow project.

| Crate                        | Description                                                                      | Documentation                               |
| ---------------------------- | -------------------------------------------------------------------------------- | ------------------------------------------- |
| [`hdfs_native_object_store`] | Use HDFS as [`object_store`] backend                                             | [(README)][hdfs_native_object_store-readme] |
| [`ic_object_store`]          | Use [ICP] blockchain as [`object_store`] backend                                 | [(README)][ic_object_store-readme]          |
| [`anda_object_store`]        | Extends the [`object_store`] with metadata management and AES-256-GCM encryption | [(README)][anda_object_store-readme]        |

[`hdfs_native_object_store`]: https://crates.io/crates/hdfs_native_object_store
[hdfs_native_object_store-readme]: https://github.com/datafusion-contrib/hdfs-native-object-store
[`ic_object_store`]: https://crates.io/crates/ic_object_store
[ic_object_store-readme]: https://github.com/ldclabs/ic-oss/tree/main/src/ic_object_store
[`anda_object_store`]: https://crates.io/crates/anda_object_store
[anda_object_store-readme]: https://github.com/ldclabs/anda-db/blob/main/rs/anda_object_store
[ICP]: https://www.internetcomputer.org/

## Release Schedule

The [`object_store`] crate follows [Semantic Versioning]. We aim to release new
versions approximately every 2 months.

Please see [the release tracker] for an up to date release schedule, to track
the progress of upcoming releases, and request features or fixes. 

[`object_store`]: https://crates.io/crates/object_store
[semantic versioning]: https://semver.org/
[the release tracker]: https://github.com/apache/arrow-rs-object-store/issues/392

Planned Release Schedule

| Approximate Date | Version  | Notes                          | Ticket                                                             |
|------------------|----------|--------------------------------|:-------------------------------------------------------------------|
| May 2026         | `0.14.0` | Major, breaking API changes    | [#673](https://github.com/apache/arrow-rs-object-store/issues/673) |
| Aug 2026         | `0.14.1` | Minor, NO breaking API changes | [#761](https://github.com/apache/arrow-rs-object-store/issues/761) |
| Sep 2026         | `0.15.0` | Major, breaking API changes    | [#762](https://github.com/apache/arrow-rs-object-store/issues/762) |
