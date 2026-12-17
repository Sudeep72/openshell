#!/bin/sh
# SPDX-License-Identifier: Apache-2.0

# Give supervisors and the gateway the additional CA the layer made, in the
# ConfigMap the feature's Helm values name.
set -eu
kubectl create namespace openshell --dry-run=client --output=yaml | kubectl apply --filename=-
kubectl --namespace openshell create configmap openshell-test-additional-ca \
  --from-file=ca.crt=/etc/openshell-test/additional-ca/ca.pem \
  --dry-run=client --output=yaml | kubectl apply --filename=-
