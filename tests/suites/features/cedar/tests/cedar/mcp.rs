// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

//! MCP request profiles under a Cedar policy: the profiles of the
//! conformance suite's `network_l7::mcp` module, with its YAML MCP endpoint
//! written as Cedar. The accepted MCP revisions are endpoint settings, which
//! come through the policy API.
//!
//! The fixture is the conformance module's; a features suite can't depend
//! on the conformance crate.

use std::sync::{Arc, Mutex, PoisonError};

use host_server_support::{HttpRecorder, Request, Response, TEST_HOST};
use sandbox_clients_support::scripts::MCP_CLIENT;
use serde_json::{Value, json};
use testkit::sdk::raw::proto;
use testkit::{Context, Result, ResultExt as _};

use crate::{cedar_policy, python_caller, python_to_test_host, test_host_endpoint};

/// The sessionless MCP revision, which needs no initialization and carries
/// request metadata in headers and `_meta`.
const SESSIONLESS: &str = "2026-07-28";
/// The path the fixture serves MCP on.
const MCP_PATH: &str = "/mcp";
/// The JSON-RPC body limit the conformance profiles set.
const MAX_BODY_BYTES: u32 = 65_536;

/// The sessionless revision: discovery, an allowed and a denied tool, and a
/// subscription stream.
#[testkit::test]
async fn mcp_sessionless_tools_and_subscription(cx: &mut Context) -> testkit::Result {
    run_profile(cx, "mcpsl", &[SESSIONLESS]).await
}

/// Each legacy revision: initialization, then an allowed and a denied tool.
#[testkit::test]
async fn mcp_legacy_revisions_authorize_tools(cx: &mut Context) -> testkit::Result {
    for (suffix, version) in [("m0326", "2025-03-26"), ("m0618", "2025-06-18")] {
        run_profile(cx, suffix, &[version]).await?;
    }
    Ok(())
}

/// An endpoint that accepts a legacy and the sessionless revision authorizes
/// tools under each.
#[testkit::test]
async fn mcp_multi_version_endpoint_authorizes_tools(cx: &mut Context) -> testkit::Result {
    run_profile(cx, "mcpmv", &["2025-11-25", SESSIONLESS]).await
}

/// Start a fresh fixture for `versions`, and run [`MCP_CLIENT`] for them in
/// a sandbox whose Cedar policy accepts them.
async fn run_profile(cx: &Context, suffix: &str, versions: &[&str]) -> Result {
    let supported: Vec<String> = versions.iter().map(ToString::to_string).collect();
    let received = Arc::new(Mutex::new(Vec::new()));
    let server =
        HttpRecorder::serve(move |request| fixture(request, &supported, &received)).await?;

    let mut policy = cedar_policy(source(server.port, versions));
    policy.endpoint_settings.push(proto::NetworkEndpoint {
        host: TEST_HOST.to_string(),
        port: u32::from(server.port),
        path: MCP_PATH.to_string(),
        json_rpc_max_body_bytes: MAX_BODY_BYTES,
        mcp: Some(proto::McpOptions {
            versions: versions.iter().map(ToString::to_string).collect(),
            ..proto::McpOptions::default()
        }),
        ..proto::NetworkEndpoint::default()
    });
    let sandbox = cx.python_sandbox(suffix, policy).create_ready().await?;
    let output = sandbox
        .run_python(
            MCP_CLIENT,
            &[
                TEST_HOST,
                &server.port.to_string(),
                &json!(versions).to_string(),
            ],
        )
        .await
        .context(format!("MCP revisions {versions:?}"))?;
    for version in versions {
        let marker = format!("MCP_OK version={version}");
        testkit::ensure!(
            output.stdout.lines().any(|line| line == marker),
            "{versions:?}: the client didn't finish {version}:\n{}",
            output.stdout
        );
    }
    Ok(())
}

/// Cedar source for the conformance profile's YAML MCP endpoint: the methods
/// its rules allow, the `read_status` tool, and a deny rule for the
/// `read_details` tool. A YAML MCP endpoint also admits the receive stream
/// and client responses, which Cedar permits explicitly.
fn source(port: u16, versions: &[&str]) -> String {
    let mut methods = vec!["server/discover", "subscriptions/listen"];
    if versions.iter().any(|version| *version != SESSIONLESS) {
        methods.extend(["initialize", "notifications/initialized"]);
    }
    let methods: Vec<String> = methods.iter().map(|method| format!("{method:?}")).collect();
    let endpoint = test_host_endpoint(port);
    let caller = python_caller();
    python_to_test_host(
        port,
        &format!(
            r#"
@path("{MCP_PATH}")
@protocol("mcp")
permit (
    principal is Sandbox::Process,
    action == Sandbox::Action::"HttpRequest",
    resource == {endpoint}
)
when {{
    {caller}
    && context.path == "{MCP_PATH}"
    && !context.jsonrpc_response
    && ([{methods}].contains(context.jsonrpc_method)
        || (context.jsonrpc_method == "tools/call" && context.mcp_tool == "read_status"))
}};

@path("{MCP_PATH}")
@protocol("mcp")
permit (
    principal is Sandbox::Process,
    action == Sandbox::Action::"HttpRequest",
    resource == {endpoint}
)
when {{
    {caller}
    && context.path == "{MCP_PATH}"
    && ((context.method == "GET" && context.jsonrpc_receive_stream)
        || context.jsonrpc_response)
}};

@path("{MCP_PATH}")
@protocol("mcp")
forbid (
    principal is Sandbox::Process,
    action == Sandbox::Action::"HttpRequest",
    resource == {endpoint}
)
when {{ context.jsonrpc_method == "tools/call" && context.mcp_tool == "read_details" }};
"#,
            methods = methods.join(", "),
        ),
    )
}

/// The MCP fixture. It records each parsed request as `[version, method,
/// tool]` in `received` before checking it, so rejected requests stay
/// visible in later tool results.
fn fixture(request: &Request, supported: &[String], received: &Mutex<Vec<Value>>) -> Response {
    if request.method() == "GET" {
        return Response::new(if request.path() == "/" { 200 } else { 405 });
    }
    let Ok(message) = serde_json::from_str::<Value>(&request.body) else {
        return bad_request("the request body is not JSON");
    };
    let method = message["method"].as_str().unwrap_or_default();
    let params = &message["params"];
    let version = if method == "initialize" {
        params["protocolVersion"].as_str().map(ToString::to_string)
    } else {
        request.header("mcp-protocol-version")
    };
    let received_now = {
        let mut received = received.lock().unwrap_or_else(PoisonError::into_inner);
        received.push(json!([version, method, params.get("name")]));
        received.clone()
    };
    // The revision, and for the sessionless revision its metadata, must
    // arrive as the client sent them.
    let Some(version) = version.filter(|version| {
        request.path() == MCP_PATH
            && supported.contains(version)
            && (version != SESSIONLESS || sessionless_metadata_intact(request, &message, version))
    }) else {
        return bad_request("request revision or metadata did not reach the fixture intact");
    };
    let sessionless = version == SESSIONLESS;

    let result = match method {
        "initialize" if !sessionless => json!({
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "openshell-profile-fixture", "version": "1"},
        }),
        "notifications/initialized" if !sessionless => return Response::new(202),
        "server/discover" if sessionless => json!({
            "supportedVersions": [version],
            "capabilities": {"tools": {"listChanged": true}},
            "ttlMs": 0,
            "cacheScope": "private",
            "_meta": {
                "io.modelcontextprotocol/serverInfo": {
                    "name": "openshell-sessionless-fixture", "version": "1"
                }
            },
        }),
        // Both tool names work upstream; the sandbox owns the policy denial.
        "tools/call" => {
            let mut result = json!({
                "content": [{"type": "text", "text": params["name"]}],
                "isError": false,
                "_meta": {"fixtureRequests": received_now},
            });
            if sessionless {
                result["resultType"] = json!("complete");
            }
            result
        }
        "subscriptions/listen" if sessionless => return subscription(&message),
        _ => return bad_request("unexpected method for the selected fixture revision"),
    };
    Response::json(&json!({"jsonrpc": "2.0", "id": message["id"], "result": result}))
}

/// A subscription stream that acknowledges, sends one notification, and
/// completes.
fn subscription(message: &Value) -> Response {
    let meta = json!({"io.modelcontextprotocol/subscriptionId": message["id"]});
    let events = [
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/subscriptions/acknowledged",
            "params": {"notifications": message["params"]["notifications"], "_meta": meta},
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/tools/list_changed",
            "params": {"_meta": meta},
        }),
        json!({
            "jsonrpc": "2.0",
            "id": message["id"],
            "result": {"resultType": "complete", "_meta": meta},
        }),
    ];
    let body: String = events
        .iter()
        .map(|event| format!("event: message\ndata: {event}\n\n"))
        .collect();
    Response::new(200)
        .header("Content-Type", "text/event-stream")
        .body(body)
}

/// Whether a sessionless request carries its `version` and method in the
/// MCP headers and `_meta`, and a tool call its tool name in `Mcp-Name`.
fn sessionless_metadata_intact(request: &Request, message: &Value, version: &str) -> bool {
    let method = message["method"].as_str().unwrap_or_default();
    let params = &message["params"];
    let meta = &params["_meta"];
    request.header("mcp-protocol-version").as_deref() == Some(version)
        && request.header("mcp-method").as_deref() == Some(method)
        && meta["io.modelcontextprotocol/protocolVersion"] == version
        && meta["io.modelcontextprotocol/clientCapabilities"] == json!({})
        && (method != "tools/call"
            || request.header("mcp-name").as_deref() == params["name"].as_str())
}

fn bad_request(reason: &str) -> Response {
    Response::new(400)
        .header("Content-Type", "text/plain")
        .body(reason)
}
