// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

//! Create a sandbox with a Cedar policy and the middleware the content guard
//! smoke needs. The CLI sends Cedar source only, so `smoke.sh` creates a
//! Cedar sandbox through the policy API with this program. Configuration a
//! Cedar policy cannot carry, the `network_middlewares` and `process`
//! sections, comes from a YAML file in policy syntax.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use openshell_core::proto::{
    CreateSandboxRequest, GetSandboxRequest, SandboxPhase, SandboxSpec,
    open_shell_client::OpenShellClient, workspace_selector,
};

/// How long to wait for the sandbox to become ready, as `sandbox create`
/// does for a sandbox that pulls no new image.
const READY_TIMEOUT: Duration = Duration::from_secs(180);
const POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Parser)]
struct Args {
    /// Plaintext gateway endpoint, such as `http://127.0.0.1:8080`.
    #[arg(long)]
    endpoint: String,
    /// Sandbox name.
    #[arg(long)]
    name: String,
    /// Cedar policy source file.
    #[arg(long)]
    policy: PathBuf,
    /// YAML file with the `network_middlewares` and `process` sections.
    #[arg(long)]
    config: PathBuf,
    /// Workspace to create the sandbox in.
    #[arg(long, default_value = "default")]
    workspace: String,
    /// The sandbox command.
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let source = std::fs::read_to_string(&args.policy)?;
    let config_yaml = std::fs::read_to_string(&args.config)?;
    let config = openshell_policy::parse_sandbox_policy(&format!("version: 1\n{config_yaml}"))?;
    let mut policy = openshell_policy::cedar_sandbox_policy(source)?;
    policy.network_middlewares = config.network_middlewares;
    policy.process = config.process;

    let mut client = OpenShellClient::connect(args.endpoint).await?;
    let workspace_scope = Some(workspace_selector(args.workspace));
    client
        .create_sandbox(CreateSandboxRequest {
            workspace_scope: workspace_scope.clone(),
            name: args.name.clone(),
            spec: Some(SandboxSpec {
                policy: Some(policy),
                command: args.command,
                ..SandboxSpec::default()
            }),
            ..CreateSandboxRequest::default()
        })
        .await?;

    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        let sandbox = client
            .get_sandbox(GetSandboxRequest {
                workspace_scope: workspace_scope.clone(),
                name: args.name.clone(),
            })
            .await?
            .into_inner()
            .sandbox;
        let status = sandbox.and_then(|sandbox| sandbox.status);
        let phase = status.as_ref().map(|status| status.phase());
        if phase == Some(SandboxPhase::Ready) {
            return Ok(());
        }
        if phase == Some(SandboxPhase::Error) || Instant::now() >= deadline {
            return Err(format!("sandbox {} did not become ready: {status:?}", args.name).into());
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}
