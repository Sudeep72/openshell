// SPDX-License-Identifier: Apache-2.0

//! Capacity decisions for a homogeneous worker pool.

pub(crate) mod scale_down;

use openshell_sandboxd_backend_interface::EvidenceRegistry;
use openshell_sandboxd_proto::{NodeStatus, Resources};

use crate::nodes::{has_supported_backend, view_of};
use crate::scheduler::{Demand, NodeView};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScaleOutPlan {
    pub additional_workers: usize,
    pub waiting_at_pool_limit: usize,
    pub cannot_fit_worker: usize,
}

/// Pack pending launches into live, starting, and then new workers.
///
/// Pass launches in queue order and live views that reflect all held reservations.
/// Pending demand must be unique and exclude pinned launches and generations
/// that hold a reservation. `worker_template` describes a usable empty worker.
/// `growth_budget` is the number of workers the provider can add beyond its
/// current target, which already includes workers starting.
#[must_use]
pub fn plan_scale_out(
    pending: &[Demand],
    workers: &[NodeView],
    worker_template: &NodeView,
    starting_workers: usize,
    growth_budget: usize,
) -> ScaleOutPlan {
    let mut plan = ScaleOutPlan::default();
    let mut live = workers.to_vec();
    let mut future = Vec::new();
    for &demand in pending {
        if simulate_fit(&mut live, demand) || simulate_fit(&mut future, demand) {
            continue;
        }
        if !worker_template.fits(demand) {
            plan.cannot_fit_worker += 1;
            continue;
        }
        if future.len() >= starting_workers {
            if plan.additional_workers == growth_budget {
                plan.waiting_at_pool_limit += 1;
                continue;
            }
            plan.additional_workers += 1;
        }
        let mut worker = worker_template.clone();
        worker.simulate_reservation(demand);
        future.push(worker);
    }
    plan
}

pub(crate) fn observed_scale_up_target(
    demand: Demand,
    workers: &[NodeStatus],
    max_workers: usize,
    evidence: &EvidenceRegistry,
) -> Option<usize> {
    let first = workers.first()?;
    if first.allocatable.is_none()
        || workers.len() >= max_workers
        || workers.iter().any(|worker| {
            worker.draining
                || worker.committed.is_none()
                || worker.allocatable != first.allocatable
                || worker.max_instances != first.max_instances
                || worker.architecture != first.architecture
                || worker.backend != first.backend
        })
        || !has_supported_backend(first, evidence)
    {
        return None;
    }

    let mut template = first.clone();
    template.committed = Some(Resources::default());
    template.instance_count = 0;
    template.reservations.clear();
    let template = view_of(&template, evidence);
    let live = workers
        .iter()
        .map(|worker| view_of(worker, evidence))
        .collect::<Vec<_>>();
    let plan = plan_scale_out(&[demand], &live, &template, 0, max_workers - live.len());
    (plan.additional_workers > 0).then(|| live.len() + plan.additional_workers)
}

fn simulate_fit(workers: &mut [NodeView], demand: Demand) -> bool {
    let worker = workers
        .iter_mut()
        .filter(|worker| worker.fits(demand))
        .min_by_key(|worker| (worker.free_memory_mib, worker.free_cpu_millis));
    worker.is_some_and(|worker| {
        worker.simulate_reservation(demand);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SANDBOX: Demand = Demand {
        vcpus: 1,
        cpu_millis: 1_000,
        memory_mib: 1_024,
        disk_mib: 4_096,
    };

    fn worker() -> NodeView {
        NodeView {
            connected: true,
            backend_supported: true,
            max_instances: 4,
            free_vcpus: 16,
            free_cpu_millis: 16_000,
            free_memory_mib: 16_384,
            free_disk_mib: 32_768,
            ..NodeView::default()
        }
    }

    #[cfg(feature = "firecracker")]
    #[test]
    fn recommends_a_second_worker_only_for_capacity_blocked_launches() {
        let evidence = crate::default_evidence_registry();
        let mut node = NodeStatus {
            backend: Some(openshell_sandboxd_proto::RuntimeBackend {
                name: "firecracker".to_owned(),
                fence_evidence_schema:
                    openshell_sandboxd_backend_firecracker::evidence::FENCE_SCHEMA.to_owned(),
                ..Default::default()
            }),
            allocatable: Some(Resources {
                vcpus: 8,
                cpu_millis: 8_000,
                memory_mib: 16_384,
                disk_mib: 32_768,
            }),
            committed: Some(Resources::default()),
            max_instances: 4,
            ..Default::default()
        };
        let target = |demand, node, max| observed_scale_up_target(demand, &[node], max, &evidence);
        assert_eq!(target(SANDBOX, node.clone(), 2), None);

        node.instance_count = 4;
        assert_eq!(target(SANDBOX, node.clone(), 2), Some(2));
        assert_eq!(target(SANDBOX, node.clone(), 1), None);
        let oversized = Demand {
            vcpus: 9,
            ..SANDBOX
        };
        assert_eq!(target(oversized, node, 2), None);
    }

    #[test]
    fn adds_only_the_workers_that_remaining_demand_needs() {
        let template = worker();
        let mut occupied = worker();
        for _ in 0..4 {
            occupied.simulate_reservation(SANDBOX);
        }
        let live = std::slice::from_ref(&occupied);
        assert_eq!(
            plan_scale_out(&[SANDBOX], live, &template, 0, 2),
            ScaleOutPlan {
                additional_workers: 1,
                ..ScaleOutPlan::default()
            }
        );
        assert_eq!(
            plan_scale_out(&[SANDBOX; 4], live, &template, 1, 1),
            ScaleOutPlan::default()
        );
        assert_eq!(
            plan_scale_out(&[SANDBOX; 9], live, &template, 1, 1),
            ScaleOutPlan {
                additional_workers: 1,
                waiting_at_pool_limit: 1,
                cannot_fit_worker: 0,
            }
        );
    }

    #[test]
    fn accounts_for_host_overhead_cpu_and_disk_in_each_simulated_reservation() {
        for template in [
            NodeView {
                free_vcpus: 1,
                ..worker()
            },
            NodeView {
                free_memory_mib: 2_048,
                ..worker()
            },
            NodeView {
                free_cpu_millis: 1_999,
                ..worker()
            },
            NodeView {
                free_disk_mib: 8_191,
                ..worker()
            },
        ] {
            let plan = plan_scale_out(
                &[SANDBOX; 2],
                std::slice::from_ref(&template),
                &template,
                0,
                2,
            );
            assert_eq!(plan.additional_workers, 1);
        }
    }

    #[test]
    fn adds_a_worker_when_free_resources_are_split_across_workers() {
        let workers = [
            NodeView {
                free_cpu_millis: 500,
                ..worker()
            },
            NodeView {
                free_memory_mib: 512,
                ..worker()
            },
        ];
        assert_eq!(
            plan_scale_out(&[SANDBOX], &workers, &worker(), 0, 1),
            ScaleOutPlan {
                additional_workers: 1,
                ..ScaleOutPlan::default()
            }
        );
    }

    #[test]
    fn ignores_unusable_nodes_and_oversized_launches() {
        let workers = [
            NodeView {
                connected: false,
                ..worker()
            },
            NodeView {
                draining: true,
                ..worker()
            },
            NodeView {
                backend_supported: false,
                ..worker()
            },
        ];
        let oversized = Demand {
            memory_mib: 16_384,
            ..SANDBOX
        };
        assert_eq!(
            plan_scale_out(&[oversized, SANDBOX], &workers, &worker(), 0, 1),
            ScaleOutPlan {
                additional_workers: 1,
                waiting_at_pool_limit: 0,
                cannot_fit_worker: 1,
            }
        );
    }
}
