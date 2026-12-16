# Registered middleware HTTP hooks

CI runs the suite on k3s with the `k3s-middleware-http-hooks` installer, which
starts the content-guard example on the node and registers it for supervisors.
Build the inputs, including the guard binary, with `nix run .#build-artifacts`,
then run:

```shell
nix run .#openshell-test-runner -- run \
  --environment ubuntu-k3s --installer k3s-middleware-http-hooks \
  --family features --package middleware-http-hooks
```

`ubuntu-docker-rootful-middleware-http-hooks` does the same for the Docker
driver with the `binaries` installer.

The environment sets `OPENSHELL_TEST_CONTENT_GUARD_REGISTRATION` to the name
registered in the gateway (typically `content-guard-example`). The suite fails
if it is missing. The gateway and supervisor must be able to reach the guard,
and the sandbox must be able to reach an upstream hosted by the test process
at `host.openshell.internal`.
