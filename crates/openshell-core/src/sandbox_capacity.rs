// SPDX-License-Identifier: Apache-2.0

//! Optional in-process capacity planning for compute drivers.

use crate::proto::compute::v1::DriverSandbox;

/// Attached only when a create failed before reserving a worker.
pub const WORKER_CAPACITY_ERROR: &str = "openshell-worker-capacity";

#[derive(Debug, PartialEq, Eq)]
pub struct CapacityDemand {
    pub ready_workers: u32,
    pub waiting_sandboxes: u32,
    pub desired_workers: u32,
}

pub trait SandboxCapacityProvider: Send + Sync {
    /// Check if a worker can take this sandbox with the capacity it reports now.
    /// Returns an error if the sandbox can never fit the configured worker.
    fn has_capacity(&self, sandbox: &DriverSandbox) -> Result<bool, tonic::Status>;

    /// Compute the desired total worker count using the current inventory.
    fn capacity_demand(&self, waiting: &[DriverSandbox]) -> Result<CapacityDemand, tonic::Status>;
}
