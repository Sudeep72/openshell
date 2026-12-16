# Cedar sandbox policies

The suite needs a gateway and supervisor built with the `experimental`
feature, because a stable gateway rejects Cedar. No CI row runs it; CI
gateways are stable builds.

The CLI sends Cedar source only, so each test creates its sandbox through the
policy API, adding what a Cedar policy cannot carry: process identity, network
middlewares, and endpoint settings.

- `middleware`: middleware set through the API redacts a request body, and
  survives a CLI `policy set` that replaces the Cedar source.
- `policy_advisor`: a denied write gets a structured L7 denial, and the
  gateway rejects the proposed rule, because a sandbox uses one policy format.
- `mcp`: the MCP profiles of the conformance suite's `network_l7::mcp`, with
  the endpoint written as Cedar.

Build the gateway with `--features openshell-gateway/experimental` and the
supervisor image with `EXTRA_CARGO_FEATURES=experimental mise run
docker:build:supervisor`, and start a gateway that uses them (see
[Docker and Podman environments](../../../../TESTING.md#docker-and-podman-environments)
for the Docker driver). Build the Python workload image with
`tasks/scripts/e2e-build-workload.sh`, then select the gateway with
`OPENSHELL_GATEWAY` and run:

```shell
cargo test --manifest-path tests/suites/features/Cargo.toml -p cedar
```

The sandbox must be able to reach a server the test process hosts at
`host.openshell.internal`.
