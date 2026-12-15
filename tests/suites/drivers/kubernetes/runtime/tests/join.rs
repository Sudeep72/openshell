// SPDX-License-Identifier: Apache-2.0

//! The Kubernetes driver starts each sandbox generation with `--join` and a
//! generation-scoped Join Secret that holds no runtime configuration or TLS
//! private key.

use k8s_openapi::api::core::v1::Secret;
use kube_support::kube::Api;
use kube_support::{Cluster, KubeResultExt as _, k8s_openapi};
use testkit::{Context, Error};

fn main() -> std::process::ExitCode {
    testkit::main()
}

const JOIN_TOKEN_ENV: &str = "OPENSHELL_JOIN_TOKEN";

/// The Join Secret the stored agent container reads its token from, after
/// checking that the container starts the runtime with `--join`.
async fn join_secret(cluster: &Cluster, sandbox: &str) -> testkit::Result<String> {
    let object = cluster.sandbox_object(sandbox).await?;
    let agent = object.data["spec"]["podTemplate"]["spec"]["containers"]
        .as_array()
        .and_then(|containers| containers.iter().find(|c| c["name"] == "agent"))
        .ok_or_else(|| Error::msg("Sandbox object has no agent container"))?;
    testkit::ensure!(
        agent["command"][1] == "--join",
        "the agent container should start the runtime with --join: {}",
        agent["command"]
    );
    agent["env"]
        .as_array()
        .and_then(|env| env.iter().find(|entry| entry["name"] == JOIN_TOKEN_ENV))
        .and_then(|entry| entry["valueFrom"]["secretKeyRef"]["name"].as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            Error::msg(format!(
                "the agent container has no {JOIN_TOKEN_ENV} Secret ref"
            ))
        })
}

/// The Secret carries the Join token and none of the file-based runtime
/// contract.
async fn expect_join_only(secrets: &Api<Secret>, name: &str) -> testkit::Result {
    let secret = secrets
        .get(name)
        .await
        .kube_context(format!("get Secret {name}"))?;
    let keys: Vec<&str> = secret
        .data
        .iter()
        .flat_map(|data| data.keys().map(String::as_str))
        .collect();
    testkit::ensure!(
        keys.contains(&"join-token"),
        "Secret {name} has no join-token: {keys:?}"
    );
    for key in ["boundary.json", "tls.crt", "tls.key"] {
        testkit::ensure!(
            !keys.contains(&key),
            "Secret {name} still carries {key}: {keys:?}"
        );
    }
    Ok(())
}

/// Each generation gets its own Join Secret, holding only the Join token.
#[testkit::test]
async fn each_generation_joins_with_its_own_join_secret(cx: &mut Context) -> testkit::Result {
    cx.expect_compute_driver("kubernetes").await?;
    let cluster = Cluster::from_env().await?;
    let secrets: Api<Secret> = cluster.api();
    let sandbox = cx
        .sandbox("jn")
        .command(["sleep", "infinity"])
        .create_ready()
        .await?;
    let first = join_secret(&cluster, sandbox.name()).await?;
    expect_join_only(&secrets, &first).await?;

    sandbox.stop().await?;
    sandbox.start().await?;

    let second = join_secret(&cluster, sandbox.name()).await?;
    testkit::ensure!(
        second != first,
        "a restarted generation should get a new Join Secret, not {first}"
    );
    expect_join_only(&secrets, &second).await
}
