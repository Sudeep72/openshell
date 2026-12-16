// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

//! Middleware on a Cedar sandbox. A Cedar policy has no middleware section,
//! so the middleware comes through the policy API, and a CLI `policy set`,
//! which sends Cedar source only, must keep it.

use std::collections::BTreeMap;

use host_server_support::{HttpRecorder, TEST_HOST};
use prost_types::value::Kind;
use sandbox_clients_support::{self as clients, http};
use testkit::sdk::raw::proto;
use testkit::{Context, Error, ResultExt as _, Sandbox};

use crate::{cedar_policy, python_to_test_host};

/// The middleware's name in the policy.
const MIDDLEWARE: &str = "redact-keys";
/// An API key the built-in regex middleware recognizes.
const SECRET: &str = "sk-abcdefghijklmnopqrstuvwxyz";
/// What the middleware puts in place of a recognized key.
const REDACTED: &str = "[REDACTED]";

/// Middleware set through the API redacts an API key from a request body
/// before it reaches upstream. After a CLI `policy set` replaces the Cedar
/// source, the middleware still applies, and `policy get` shows both.
#[testkit::test]
async fn api_middleware_survives_policy_set(cx: &mut Context) -> testkit::Result {
    let server = HttpRecorder::start("ok").await?;
    let mut policy = cedar_policy(source(server.port, &["/echo"]));
    policy
        .network_middlewares
        .insert(MIDDLEWARE.to_string(), redact_keys());
    let sandbox = cx.python_sandbox("mw", policy).create_ready().await?;

    expect_redacted(&sandbox, &server, "/echo", "on create").await?;

    // The new source also permits /after-set, so the update is observable.
    let updated = tempfile::Builder::new()
        .suffix(".cedar")
        .tempfile()
        .context("create a Cedar policy file")?;
    std::fs::write(
        updated.path(),
        source(server.port, &["/echo", "/after-set"]),
    )
    .context("write the updated Cedar policy")?;
    let path = updated.path().to_string_lossy().into_owned();
    cx.cli(["policy", "set", sandbox.name(), "--policy", &path, "--wait"])
        .await?
        .success()?;

    expect_redacted(&sandbox, &server, "/after-set", "after policy set").await?;

    let view: serde_json::Value = cx
        .cli([
            "policy",
            "get",
            sandbox.name(),
            "--full",
            "--output",
            "json",
        ])
        .await?
        .success()?
        .json()?;
    let policy = &view["policy"];
    testkit::ensure!(
        policy["cedar_policy"]["source"]
            .as_str()
            .is_some_and(|source| source.contains("/after-set"))
            && policy["network_middlewares"].get(MIDDLEWARE).is_some(),
        "policy get should show the updated Cedar source and the API-set middleware: {view}"
    );
    Ok(())
}

/// Cedar source that lets Python POST to each of `paths` on the test host at
/// `port`.
fn source(port: u16, paths: &[&str]) -> String {
    let paths: Vec<String> = paths.iter().map(|path| format!("{path:?}")).collect();
    python_to_test_host(
        port,
        &format!(
            r#"
permit (
    principal is Sandbox::Process,
    action == Sandbox::Action::"HttpRequest",
    resource == {endpoint}
)
when {{ context.method == "POST" && [{paths}].contains(context.path) }};
"#,
            endpoint = crate::test_host_endpoint(port),
            paths = paths.join(", "),
        ),
    )
}

/// The built-in regex middleware in redact mode, selecting the test host and
/// failing closed.
fn redact_keys() -> proto::NetworkMiddlewareConfig {
    let config = prost_types::Struct {
        fields: BTreeMap::from([(
            "mode".to_string(),
            prost_types::Value {
                kind: Some(Kind::StringValue("redact".to_string())),
            },
        )]),
    };
    proto::NetworkMiddlewareConfig {
        name: "Redact API keys".to_string(),
        middleware: "openshell/regex".to_string(),
        config: Some(config),
        on_error: "fail_closed".to_string(),
        endpoints: Some(proto::MiddlewareEndpointSelector {
            include: vec![TEST_HOST.to_string()],
            exclude: Vec::new(),
        }),
        order: 10,
    }
}

/// POST a body holding [`SECRET`] to `path`, and require that the request
/// reached upstream with the key redacted.
async fn expect_redacted(
    sandbox: &Sandbox,
    server: &HttpRecorder,
    path: &str,
    when: &str,
) -> testkit::Result {
    let request = clients::Request::new("POST", path)
        .header("Content-Type", "text/plain")
        .body(format!("key={SECRET}"));
    let reply = http(sandbox, TEST_HOST, server.port, &request).await?;
    testkit::ensure!(
        reply.status() == Some(200),
        "{when}: expected the permitted POST {path} to reach upstream; got {reply:?}"
    );
    let bodies: Vec<String> = server
        .requests()
        .into_iter()
        .filter(|received| received.path() == path)
        .map(|received| received.body)
        .collect();
    let body = bodies
        .last()
        .ok_or_else(|| Error::msg(format!("{when}: upstream received no POST {path}")))?;
    testkit::ensure!(
        body.contains(REDACTED) && !body.contains(SECRET),
        "{when}: expected upstream to receive the key redacted; got {body:?}"
    );
    Ok(())
}
