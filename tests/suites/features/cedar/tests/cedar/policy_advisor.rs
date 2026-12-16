// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

//! The policy advisor on a Cedar sandbox. A denial is as structured as on a
//! YAML sandbox, but the gateway rejects a proposed rule: it would merge YAML
//! network rules into a Cedar policy, and a sandbox uses one policy format.
//!
//! The `policy.local` client follows the conformance suite's
//! `policy_advisor` module, which covers the YAML flow.

use std::time::Duration;

use host_server_support::{HttpRecorder, TEST_HOST};
use sandbox_clients_support::{self as clients, http};
use serde_json::{Value, json};
use testkit::sdk::raw::proto;
use testkit::{Context, Error, Poll, ResultExt as _, Sandbox, poll_until};

use crate::{cedar_policy, python_to_test_host, test_host_endpoint};

const READY_TIMEOUT: Duration = Duration::from_mins(4);
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const PROPOSALS_ENABLED: &str = "agent_policy_proposals_enabled";
/// The gateway's reason for rejecting YAML rules in a Cedar policy.
const ONE_FORMAT: &str = "exactly one policy format";

/// A denied write gets a structured L7 denial with next steps, and the
/// gateway rejects the proposal that would allow it, leaving no draft rule.
#[testkit::test]
async fn proposals_are_rejected_for_cedar(cx: &mut Context) -> testkit::Result {
    let server = HttpRecorder::start("ok").await?;
    let sandbox = cx
        .python_sandbox("pa", cedar_policy(read_only(server.port)))
        .create_ready()
        .await?;
    enable_proposals(&sandbox).await?;
    wait_policy_local(cx, &sandbox).await?;

    let path = format!("/notes/{}", cx.run_id());
    let put = clients::Request::new("PUT", &path).body("note");
    let denied = http(&sandbox, TEST_HOST, server.port, &put).await?;
    let body = json_body(&denied);
    testkit::ensure!(
        denied.status() == Some(403)
            && body["error"] == "policy_denied"
            && body["layer"] == "l7"
            && body["protocol"] == "rest"
            && body["method"] == "PUT"
            && body["next_steps"]
                .as_array()
                .is_some_and(|steps| !steps.is_empty()),
        "expected a structured L7 denial with next steps; got {denied:?}"
    );
    let binary = body["binary"]
        .as_str()
        .filter(|binary| binary.starts_with('/'))
        .ok_or_else(|| Error::msg(format!("the denial names no binary: {body}")))?;

    let rule = format!("notes_write_{}", cx.run_id());
    let (_, submitted) = policy_local(
        &sandbox,
        "POST",
        "/v1/proposals",
        &write_proposal(&rule, server.port, &path, binary),
    )
    .await?;
    testkit::ensure!(
        submitted["accepted_chunks"].as_u64().unwrap_or(0) == 0
            && submitted["rejection_reasons"]
                .as_array()
                .is_some_and(|reasons| reasons.iter().any(|reason| reason
                    .as_str()
                    .is_some_and(|text| text.contains(ONE_FORMAT)))),
        "expected the gateway to reject the proposal for mixing policy formats; got {submitted}"
    );

    let draft = sandbox.draft_policy().await?;
    testkit::ensure!(
        !draft.chunks.iter().any(|chunk| chunk.rule_name == rule),
        "the rejected rule {rule} reached the draft policy"
    );
    testkit::ensure!(
        server.requests().is_empty(),
        "expected nothing upstream; got {:?}",
        server
            .requests()
            .iter()
            .map(|request| format!("{} {}", request.method(), request.path()))
            .collect::<Vec<_>>()
    );
    Ok(())
}

/// Cedar source that lets Python read, but not write, the test host at
/// `port`: the YAML `read-only` access preset.
fn read_only(port: u16) -> String {
    python_to_test_host(
        port,
        &format!(
            r#"
permit (
    principal is Sandbox::Process,
    action == Sandbox::Action::"HttpRequest",
    resource == {endpoint}
)
when {{ ["GET", "HEAD", "OPTIONS"].contains(context.method) }};
"#,
            endpoint = test_host_endpoint(port),
        ),
    )
}

/// A proposal of a rule `name` that lets `binary` send `PUT path` to `port`
/// on the test host.
fn write_proposal(name: &str, port: u16, path: &str, binary: &str) -> String {
    json!({
        "intent_summary": format!("Allow the test client to write {path}."),
        "operations": [{
            "addRule": {
                "ruleName": name,
                "rule": {
                    "name": name,
                    "endpoints": [{
                        "host": TEST_HOST,
                        "port": port,
                        "protocol": "rest",
                        "enforcement": "enforce",
                        "rules": [{"allow": {"method": "PUT", "path": path}}]
                    }],
                    "binaries": [{"path": binary}]
                }
            }
        }]
    })
    .to_string()
}

/// Enable proposals for the sandbox and check the effective value, which a
/// global override could change.
async fn enable_proposals(sandbox: &Sandbox) -> testkit::Result {
    sandbox
        .set_setting(
            PROPOSALS_ENABLED,
            proto::setting_value::Value::BoolValue(true),
        )
        .await?;
    let config = sandbox.config().await?;
    let value = config
        .settings
        .get(PROPOSALS_ENABLED)
        .and_then(|setting| setting.value.as_ref())
        .and_then(|value| value.value.clone());
    testkit::ensure!(
        value == Some(proto::setting_value::Value::BoolValue(true)),
        "effective {PROPOSALS_ENABLED} is {value:?}; check for a global override"
    );
    Ok(())
}

/// Send an HTTP request to `policy.local` from inside the sandbox and return
/// the status and the JSON body.
async fn policy_local(
    sandbox: &Sandbox,
    method: &str,
    path: &str,
    body: &str,
) -> testkit::Result<(u16, Value)> {
    const SCRIPT: &str = "method=$1; path=$2; body=$3; exec 3<>/dev/tcp/policy.local/80 || exit 1; \
        printf '%s %s HTTP/1.1\\r\\nHost: policy.local\\r\\nContent-Type: application/json\\r\\nContent-Length: %s\\r\\nConnection: close\\r\\n\\r\\n' \"$method\" \"$path\" \"${#body}\" >&3; \
        printf '%s' \"$body\" >&3; cat <&3";
    let output = sandbox
        .exec([
            "bash",
            "-c",
            SCRIPT,
            "policy-local-http",
            method,
            path,
            body,
        ])
        .await?
        .success()
        .context(format!("{method} http://policy.local{path}"))?;
    let (headers, json) = output.stdout.split_once("\r\n\r\n").ok_or_else(|| {
        Error::msg(format!(
            "{method} http://policy.local{path} returned no complete HTTP response: {:?}",
            output.stdout
        ))
    })?;
    let status = headers
        .split_whitespace()
        .nth(1)
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| {
            Error::msg(format!(
                "{method} http://policy.local{path} returned no status: {headers}"
            ))
        })?;
    let json = serde_json::from_str(json).map_err(|error| {
        Error::msg(format!(
            "{method} http://policy.local{path} returned invalid JSON ({error}): {json}"
        ))
    })?;
    Ok((status, json))
}

/// Wait until `policy.local` serves the current policy and answers a
/// proposal lookup, which also needs the supervisor's gateway session.
async fn wait_policy_local(cx: &Context, sandbox: &Sandbox) -> testkit::Result {
    let readiness = format!("/v1/proposals/test-{}-readiness", cx.run_id());
    let check = async || {
        let (status, current) = policy_local(sandbox, "GET", "/v1/policy/current", "").await?;
        testkit::ensure!(
            status == 200 && current["format"].is_string(),
            "policy.local returned {status} for the current policy: {current}"
        );
        let (status, lookup) = policy_local(sandbox, "GET", &readiness, "").await?;
        testkit::ensure!(
            status == 404 && lookup["error"] == "chunk_not_found",
            "policy.local proposal lookup returned {status}: {lookup}"
        );
        Ok(())
    };
    // Until it is ready, a request can fail in any way, so every failure is
    // pending.
    poll_until("policy.local", READY_TIMEOUT, POLL_INTERVAL, async || {
        Ok(match check().await {
            Ok(()) => Poll::Ready(()),
            Err(error) => Poll::Pending(error.to_string()),
        })
    })
    .await
}

/// The JSON body of `reply`'s response, or `null`.
fn json_body(reply: &clients::Http) -> Value {
    reply
        .response
        .as_ref()
        .and_then(|response| serde_json::from_slice(&response.body).ok())
        .unwrap_or(Value::Null)
}
