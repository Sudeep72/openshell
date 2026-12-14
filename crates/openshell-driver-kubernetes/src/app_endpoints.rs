// SPDX-License-Identifier: Apache-2.0

use k8s_openapi::api::core::v1::{Pod, Service};
use kube::{Api, Client};
use openshell_core::app_listener::AppListenerConfig;
use openshell_core::proto::compute::v1::{
    ResolveSupervisorAppEndpointRequest, ResolveSupervisorAppEndpointResponse,
    SupervisorAppEndpoint, compute_driver_app_endpoints_server::ComputeDriverAppEndpoints,
};
use tonic::{Request, Response, Status};

use crate::{KubernetesDriverError, SharedSupervisorConfig};

/// Validates shared supervisor listeners against their Kubernetes Pod and Service.
#[derive(Clone)]
pub struct KubernetesAppEndpoints {
    client: Client,
    shared: Option<SharedSupervisorConfig>,
    app: AppListenerConfig,
    rpc_tracer: openshell_otel::InProcessRpcTracer,
}

impl KubernetesAppEndpoints {
    pub(crate) fn new(
        client: Client,
        shared: Option<SharedSupervisorConfig>,
        app: AppListenerConfig,
    ) -> Self {
        Self {
            client,
            shared,
            app,
            rpc_tracer: openshell_otel::InProcessRpcTracer::enabled(),
        }
    }

    pub(crate) async fn resolve(
        &self,
        member_id: &str,
        runtime_address: &str,
    ) -> Result<Option<SupervisorAppEndpoint>, KubernetesDriverError> {
        if !self.app.enabled {
            return Ok(None);
        }
        let Some(shared) = &self.shared else {
            return Ok(None);
        };
        let runtime_address = runtime_address
            .parse::<std::net::SocketAddr>()
            .map_err(|_| {
                KubernetesDriverError::Precondition("invalid supervisor runtime address".into())
            })?;
        let Some(pod) = Api::<Pod>::namespaced(self.client.clone(), &shared.service_namespace)
            .get_opt(member_id)
            .await
            .map_err(KubernetesDriverError::from_kube)?
        else {
            return Ok(None);
        };
        let service = Api::<Service>::namespaced(self.client.clone(), &shared.service_namespace)
            .get(&shared.service_name)
            .await
            .map_err(KubernetesDriverError::from_kube)?;
        let Some(selector) = service
            .spec
            .as_ref()
            .and_then(|spec| spec.selector.as_ref())
            .filter(|selector| !selector.is_empty())
        else {
            return Ok(None);
        };
        if !selector.iter().all(|(key, value)| {
            pod.metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get(key))
                == Some(value)
        }) || pod.metadata.deletion_timestamp.is_some()
            || pod.metadata.uid.is_none()
        {
            return Ok(None);
        }
        let app_port = u32::from(self.app.port);
        if !pod
            .spec
            .as_ref()
            .and_then(|spec| {
                spec.containers
                    .iter()
                    .find(|container| container.name == "supervisor")
            })
            .is_some_and(|container| {
                container.ports.as_ref().is_some_and(|ports| {
                    ports.iter().any(|port| {
                        port.name.as_deref() == Some("app")
                            && u32::try_from(port.container_port).ok() == Some(app_port)
                    })
                }) && container.env.as_ref().is_some_and(|env| {
                    env.iter().any(|entry| {
                        entry.name == "OPENSHELL_APP_LISTENER_ENABLED"
                            && entry.value.as_deref() == Some("true")
                    })
                })
            })
        {
            return Ok(None);
        }
        let Some(status) = pod
            .status
            .filter(|status| status.phase.as_deref() == Some("Running"))
        else {
            return Ok(None);
        };
        let Some(host) = status
            .pod_ip
            .filter(|host| host.parse::<std::net::IpAddr>().ok() == Some(runtime_address.ip()))
        else {
            return Ok(None);
        };
        Ok(Some(SupervisorAppEndpoint {
            host,
            port: app_port,
        }))
    }
}

#[tonic::async_trait]
impl ComputeDriverAppEndpoints for KubernetesAppEndpoints {
    async fn resolve_supervisor_app_endpoint(
        &self,
        request: Request<ResolveSupervisorAppEndpointRequest>,
    ) -> Result<Response<ResolveSupervisorAppEndpointResponse>, Status> {
        self.rpc_tracer
            .trace(
                openshell_otel::rpc::RESOLVE_SUPERVISOR_APP_ENDPOINT,
                async {
                    let request = request.into_inner();
                    if request.member_id.is_empty() || request.runtime_address.is_empty() {
                        return Err(Status::invalid_argument(
                            "member_id and runtime_address are required",
                        ));
                    }
                    let endpoint = self
                        .resolve(&request.member_id, &request.runtime_address)
                        .await
                        .map_err(|error| Status::unavailable(error.to_string()))?;
                    Ok(Response::new(ResolveSupervisorAppEndpointResponse {
                        member_id: request.member_id,
                        runtime_address: request.runtime_address,
                        endpoint,
                    }))
                },
            )
            .await
    }
}
