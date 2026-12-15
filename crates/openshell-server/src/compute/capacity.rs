// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;
use std::time::Duration;

use openshell_core::proto::{Sandbox, SandboxCondition, SandboxPhase};
use openshell_core::{ObjectId, ObjectWorkspace};
use tokio::sync::watch;
use tonic::{Code, Status};

use crate::ServerState;
use crate::persistence::{ObjectListQuery, ObjectType};

use super::{
    ComputeRuntime, provisioning_operation, sandbox_resource_version, upsert_ready_condition,
};

pub(super) fn waiting_for_worker(sandbox: &Sandbox) -> Option<bool> {
    if sandbox.phase() != i32::from(SandboxPhase::Provisioning) {
        return None;
    }
    sandbox
        .status
        .as_ref()?
        .provisioning
        .as_ref()?
        .capacity_wait_await_main_process_attachment
}

pub(super) fn apply_waiting_condition(sandbox: &mut Sandbox) {
    upsert_ready_condition(
        &mut sandbox.status,
        SandboxCondition {
            r#type: "Ready".to_owned(),
            status: "False".to_owned(),
            reason: "WaitingForWorkerCapacity".to_owned(),
            message: "Waiting for a microVM worker with enough capacity".to_owned(),
            ..Default::default()
        },
    );
}

impl ComputeRuntime {
    pub(crate) fn capacity_waiting_enabled(&self) -> bool {
        self.sandbox_capacity.is_some()
    }

    async fn waiting_sandboxes(&self) -> Result<Vec<Sandbox>, Status> {
        let records = self
            .store
            .collect_records(Sandbox::object_type(), ObjectListQuery::AllWorkspaces)
            .await
            .map_err(|_| Status::unavailable("unable to read sandbox capacity queue"))?;
        let mut waiting = Vec::new();
        for record in records {
            let sandbox = super::decode_sandbox_record(&record)
                .map_err(|_| Status::internal("unable to decode queued sandbox"))?;
            if waiting_for_worker(&sandbox).is_some() {
                waiting.push(sandbox);
            }
        }
        waiting.sort_by_key(|sandbox| {
            let created = sandbox
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.created_time.as_ref());
            (
                created.map(|time| (time.seconds, time.nanos)),
                sandbox.object_id().to_string(),
            )
        });
        Ok(waiting)
    }

    pub(crate) async fn sandbox_capacity_demand(
        &self,
    ) -> Result<openshell_core::sandbox_capacity::CapacityDemand, Status> {
        let provider = self.sandbox_capacity.as_ref().ok_or_else(|| {
            Status::unimplemented("the compute driver has no sandbox capacity provider")
        })?;
        let waiting = self.waiting_sandboxes().await?;
        let inputs = waiting
            .iter()
            .map(|sandbox| self.driver_sandbox_for_launch(sandbox))
            .collect::<Result<Vec<_>, _>>()?;
        provider.capacity_demand(&inputs)
    }

    pub(super) async fn queue_for_worker_capacity(
        &self,
        starting: &Sandbox,
        await_attachment: bool,
    ) -> Result<Sandbox, Status> {
        for _ in 0..super::START_PHASE_CAS_RETRY_LIMIT {
            let current = self
                .store
                .get_message::<Sandbox>(starting.object_id())
                .await
                .map_err(|_| Status::unavailable("unable to read sandbox before queuing"))?
                .ok_or_else(|| Status::not_found("sandbox removed before queuing"))?;
            provisioning_operation::ensure_current_result(&current, starting)?;
            if current.phase() != i32::from(SandboxPhase::Provisioning) {
                return Err(Status::aborted("sandbox phase changed before queuing"));
            }
            let updated = self
                .store
                .update_message_cas::<Sandbox, _>(
                    starting.object_id(),
                    sandbox_resource_version(&current),
                    |sandbox| {
                        let record = sandbox
                            .status
                            .get_or_insert_with(Default::default)
                            .provisioning
                            .get_or_insert_with(|| {
                                super::provisioning_deadline::new_preparation_record(
                                    openshell_core::time::now_ms(),
                                    self.image_preparation_timeout_seconds,
                                    self.provisioning_repair_window_ms,
                                )
                            });
                        record.capacity_wait_await_main_process_attachment = Some(await_attachment);
                        record.deadline = None;
                        record.preparation_deadline = None;
                        apply_waiting_condition(sandbox);
                    },
                )
                .await;
            match updated {
                Ok(sandbox) => {
                    self.sandbox_index.update_from_sandbox(&sandbox);
                    self.sandbox_watch_bus.notify(sandbox.object_id());
                    return Ok(sandbox);
                }
                Err(crate::persistence::PersistenceError::Conflict { .. }) => {}
                Err(_) => {
                    return Err(Status::unavailable(
                        "unable to persist sandbox capacity wait",
                    ));
                }
            }
        }
        Err(Status::aborted(
            "sandbox changed while queuing for capacity",
        ))
    }

    async fn retry_capacity_create(
        &self,
        state: &ServerState,
        queued: &Sandbox,
    ) -> Result<(), Status> {
        let Some(provider) = &self.sandbox_capacity else {
            return Ok(());
        };
        let (lifecycle_guard, mutation_guard) = self
            .sandbox_create_guards(queued.object_workspace(), queued.object_id())
            .await
            .map_err(|_| Status::unavailable("unable to lock capacity-blocked sandbox"))?;
        let Some(sandbox) = self
            .store
            .get_message::<Sandbox>(queued.object_id())
            .await
            .map_err(|_| Status::unavailable("unable to reload capacity-blocked sandbox"))?
        else {
            return Ok(());
        };
        let Some(await_attachment) = waiting_for_worker(&sandbox) else {
            return Ok(());
        };
        let mut driver_sandbox = self.driver_sandbox_for_launch(&sandbox)?;
        let capacity = provider.has_capacity(&driver_sandbox);
        if capacity.as_ref().is_err_and(|status| {
            matches!(
                status.code(),
                Code::InvalidArgument | Code::FailedPrecondition
            )
        }) {
            drop(mutation_guard);
            self.mark_sandbox_error(
                &sandbox,
                "WorkerCapacityInvalid",
                "The sandbox no longer fits the configured microVM worker",
            )
            .await;
            return Ok(());
        }
        if !capacity? {
            return Ok(());
        }

        let inputs =
            crate::grpc::policy::resolve_sandbox_create_runtime_inputs(state, &sandbox).await?;
        drop(mutation_guard);
        let authentication = self
            .encode_persisted_launch_authentication(
                state.sandbox_session_jwt_authority.as_deref(),
                &sandbox,
            )
            .await?;
        if let Some(spec) = driver_sandbox.spec.as_mut() {
            spec.await_main_process_attachment = await_attachment;
            spec.launch_authentication = authentication;
            if let Some(policy) = inputs.effective_policy {
                spec.policy = Some(policy);
            }
        }
        Box::pin(self.dispatch_sandbox_create(sandbox, driver_sandbox, None, lifecycle_guard))
            .await?;
        Ok(())
    }
}

pub(crate) async fn run_capacity_queue(
    state: Arc<ServerState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(Duration::from_secs(3));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = ticker.tick() => {}
        }
        match state.compute.waiting_sandboxes().await {
            Ok(waiting) => {
                for sandbox in waiting {
                    if *shutdown.borrow() {
                        return;
                    }
                    if let Err(error) =
                        Box::pin(state.compute.retry_capacity_create(&state, &sandbox)).await
                        && !matches!(error.code(), Code::Aborted | Code::NotFound)
                    {
                        tracing::warn!(sandbox_id = %sandbox.object_id(), code = ?error.code(), "Capacity queued sandbox launch did not complete");
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "Failed to read worker capacity queue"),
        }
    }
}
