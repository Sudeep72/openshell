# SPDX-License-Identifier: Apache-2.0

FROM fullstorydev/grpcurl:v1.9.3 AS grpcurl

FROM python:3.12-slim AS proto
RUN apt-get update && apt-get install --no-install-recommends -y protobuf-compiler libprotobuf-dev \
    && rm -rf /var/lib/apt/lists/*
COPY proto /proto
RUN protoc -I /proto -I /usr/include --include_imports --descriptor_set_out=/gateway.protoset /proto/openshell.proto

FROM python:3.12-slim
WORKDIR /app
COPY --chmod=0555 --from=grpcurl /bin/grpcurl /usr/local/bin/grpcurl
COPY --chmod=0444 --from=proto /gateway.protoset /app/gateway.protoset
COPY --chmod=0444 deploy/kube/sandboxd-autoscaler/controller.py /app/controller.py
RUN chmod 0755 /app
USER 65532:65532
ENTRYPOINT ["python3", "-B", "-u", "/app/controller.py"]
