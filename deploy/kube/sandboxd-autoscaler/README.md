<!-- SPDX-License-Identifier: Apache-2.0 -->

# OpenShell Cluster Autoscaler

OpenShell Cluster Autoscaler (OCA) reconciles `GetSandboxCapacityDemand` with a
node pool's target. The GKE provider manages a single-zone worker pool. Run one
replica with a `Recreate` rollout strategy on the control pool. Give its
Kubernetes service account GKE Workload Identity access to get the node pool,
get its managed instance group, and resize the dedicated pool. Disable native
GKE autoscaling on that pool.

Build the controller image from the repository root using
`deploy/kube/sandboxd-autoscaler/Dockerfile`. Configure the Deployment with:

| Variable | Value |
|---|---|
| `OCA_PROVIDER` | `gke` |
| `OCA_MAX_WORKERS` | Maximum total workers for this pool |
| `OCA_GATEWAY_ADDRESS` | Direct gateway service and gRPC port |
| `OCA_GATEWAY_AUTHORITY` | DNS name on the gateway's TLS certificate |
| `OCA_GATEWAY_TLS_DIR` | Read-only mount with `ca.crt`, `tls.crt`, and `tls.key` |
| `GKE_PROJECT`, `GKE_REGION`, `GKE_CLUSTER` | GKE cluster identifiers |
| `GKE_WORKER_ZONE`, `GKE_WORKER_POOL` | Dedicated worker zone and node pool |

Use a client certificate with `OU=discovery`. In the gateway's
`openshell.gateway.auth.discovery_grants_file`, add an entry to `readers` with
`certificate_sha256` set to the lowercase fingerprint of the certificate and
`sandbox_capacity` set to `true`. The grant permits only the capacity RPC. Mount
a writable `/tmp` for the readiness file and check `test -f /tmp/oca-ready` in
the Deployment's readiness probe.

When mounting the grants file through Helm, include the sandboxd client TLS
volume and mount alongside it. Helm replaces the `server.extraVolumes` and
`server.extraVolumeMounts` lists when you supply new values.

Set `sandboxd.scheduling.worker_capacity` on the gateway to enable the capacity
queue. Start with at least one worker. For a worker with four slots, launch four
sandboxes and then create a fifth. Check that it reports `WaitingForWorkerCapacity`,
that OCA records one `oca_resize_requested` event, and that the sandbox becomes
ready without another create. Scale-in observations appear in the gateway logs.
