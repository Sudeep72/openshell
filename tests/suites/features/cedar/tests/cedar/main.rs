// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

//! Cedar sandbox policies against a gateway and supervisor built with the
//! `experimental` feature. A stable gateway rejects Cedar, so this suite has
//! no CI row; see the README.
//!
//! The CLI sends Cedar source only, so each test creates its sandbox through
//! the policy API with the configuration a Cedar policy cannot express:
//! process identity, network middlewares, and endpoint settings.
//! - `middleware`: middleware set through the API redacts a request body and
//!   survives a CLI `policy set`.
//! - `policy_advisor`: an L7 denial is structured, and the gateway rejects
//!   a proposed rule, because a Cedar policy takes no merged YAML rules.
//! - `mcp`: a Cedar policy authorizes MCP tool calls by method and tool.

mod mcp;
mod middleware;
mod policy_advisor;

use host_server_support::TEST_HOST;
use testkit::PYTHON_BINARIES;
use testkit::sdk::raw::proto;

fn main() -> std::process::ExitCode {
    testkit::main()
}

/// The user and group the sandbox workload runs as, as testkit's base YAML
/// policy sets them in its `process` section.
const SANDBOX_IDENTITY: &str = "sandbox";

/// A Cedar sandbox policy with `source`, the base policy's process identity,
/// and best-effort Landlock. The supervisor adds its baseline filesystem
/// paths, such as `/usr`, `/lib`, `/etc`, `/proc` and `/tmp`, to the grants
/// in `source`.
fn cedar_policy(source: String) -> proto::SandboxPolicy {
    proto::SandboxPolicy {
        version: 1,
        landlock: Some(proto::LandlockPolicy {
            compatibility: "best_effort".to_string(),
        }),
        process: Some(proto::ProcessPolicy {
            run_as_user: SANDBOX_IDENTITY.to_string(),
            run_as_group: SANDBOX_IDENTITY.to_string(),
        }),
        cedar_policy: Some(proto::CedarPolicy { source }),
        ..proto::SandboxPolicy::default()
    }
}

/// Grant the workload its working directory, `/sandbox`, which also holds
/// the Python the workload image installs.
const WORKDIR_GRANT: &str = r#"
permit (
    principal is Sandbox::Process,
    action in [Sandbox::Action::"ReadFile", Sandbox::Action::"WriteFile"],
    resource in Sandbox::FilesystemPath::"/sandbox"
);
"#;

/// The Cedar condition that the calling binary is one of
/// [`PYTHON_BINARIES`]. Those are globs, which Cedar sees through
/// `context.binary_globs`.
fn python_caller() -> String {
    let globs: Vec<String> = PYTHON_BINARIES
        .iter()
        .map(|glob| format!("{glob:?}"))
        .collect();
    format!("context.binary_globs.containsAny([{}])", globs.join(", "))
}

/// The Cedar entity for `port` on the test host.
fn test_host_endpoint(port: u16) -> String {
    format!("Sandbox::NetworkEndpoint::\"{TEST_HOST}:{port}\"")
}

/// [`WORKDIR_GRANT`], and a permit for Python to connect to `port` on the
/// test host, followed by `requests`, the policy's `HttpRequest` statements.
fn python_to_test_host(port: u16, requests: &str) -> String {
    let endpoint = test_host_endpoint(port);
    let caller = python_caller();
    format!(
        r#"{WORKDIR_GRANT}
permit (
    principal is Sandbox::Process,
    action == Sandbox::Action::"NetworkConnect",
    resource == {endpoint}
)
when {{ {caller} }};
{requests}"#
    )
}
