// SPDX-License-Identifier: Apache-2.0

//! The sandbox runtime joins its supervisor with a single-use Join token, so
//! the workload never sees runtime configuration, private keys, or the Join
//! credentials, on its first start or after a restart.

use testkit::{Context, ResultExt as _};

/// Checks run inside the workload. `$0` and `$1` come from the exec, so the
/// script also checks that exec arguments and the working directory reach the
/// workload unchanged.
const CHECK: &str = r#"set -eu
for path in \
    /.openshell/state/bootstrap/boundary.json \
    /.openshell/state/bootstrap/bootstrap-token \
    /.openshell/state/bootstrap/tls.key \
    /.openshell/channel/sandbox/server.key; do
    if test -e "$path"; then echo "workload can see $path"; exit 1; fi
done
leaked=$(env | cut -d= -f1 | grep -E '^OPENSHELL_(BOUNDARY_BOOTSTRAP_|JOIN_TOKEN$|SUPERVISOR_ADDRESS$)' || true)
if test -n "$leaked"; then echo "workload environment has $leaked"; exit 1; fi
test "$CONFORMANCE_JOIN_VALUE" = preserved
test "$PWD" = /sandbox
test "$0" = join-check
test "$1" = join-argument
echo join-ok"#;

async fn expect_clean_workload(sandbox: &testkit::Sandbox, when: &str) -> testkit::Result {
    sandbox
        .exec(["sh", "-c", CHECK, "join-check", "join-argument"])
        .await?
        .expect_stdout("join-ok\n")
        .context(format!("workload checks {when}"))?;
    Ok(())
}

/// A new sandbox and a restarted one both run without runtime configuration
/// files or Join credentials in the workload, and keep the user's environment.
#[testkit::test]
async fn runtime_join_leaves_no_configuration_in_the_workload(
    cx: &mut Context,
) -> testkit::Result {
    let sandbox = cx
        .sandbox("jn")
        .command(["sleep", "infinity"])
        .spec(|spec| {
            spec.environment.insert(
                "CONFORMANCE_JOIN_VALUE".to_string(),
                "preserved".to_string(),
            );
        })
        .create_ready()
        .await?;
    expect_clean_workload(&sandbox, "after create").await?;

    sandbox.stop().await?;
    sandbox.start().await?;
    expect_clean_workload(&sandbox, "after restart").await
}
