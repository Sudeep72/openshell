// SPDX-License-Identifier: Apache-2.0

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use openshell_core::sandbox_placement::{PlacementPhase, SandboxPlacement};
use openshell_sandboxd_proto::{NodeStatus, Resources};
use tracing::info;

use crate::config::ScaleDownObservationConfig;

pub struct ScaleDownObserver {
    config: ScaleDownObservationConfig,
    idle: HashMap<String, IdleWorker>,
    recommended: BTreeSet<String>,
}

struct IdleWorker {
    manager_instance_id: String,
    since: Instant,
}

impl ScaleDownObserver {
    pub(crate) fn new(config: ScaleDownObservationConfig) -> Self {
        info!(
            mode = "observe",
            idle_grace_seconds = config.idle_grace_seconds,
            min_workers = config.min_workers,
            "Sandboxd scale-down observation enabled"
        );
        Self {
            config,
            idle: HashMap::new(),
            recommended: BTreeSet::new(),
        }
    }

    pub(crate) fn reset(&mut self, reason: &'static str) {
        for node in std::mem::take(&mut self.recommended) {
            log_withdrawal(&node, reason);
        }
        self.idle.clear();
    }

    pub(crate) fn observe<'a>(
        &mut self,
        now: Instant,
        fresh_workers: impl IntoIterator<Item = &'a NodeStatus>,
        placements: &[SandboxPlacement],
    ) {
        if placements.iter().any(|record| {
            matches!(
                record.phase,
                PlacementPhase::Placing | PlacementPhase::Launching
            )
        }) {
            self.reset("placement_in_progress");
            return;
        }

        let occupied_nodes: HashSet<_> = placements
            .iter()
            .filter_map(|record| record.node.as_deref())
            .collect();
        let mut ready_workers = 0usize;
        let mut idle_now = HashSet::new();
        for worker in fresh_workers {
            if worker.draining || worker.max_instances == 0 || worker.committed.is_none() {
                continue;
            }
            ready_workers += 1;
            if !is_empty(worker) || occupied_nodes.contains(worker.node_name.as_str()) {
                continue;
            }
            let name = worker.node_name.as_str();
            idle_now.insert(name);
            let idle = self
                .idle
                .entry(name.to_owned())
                .or_insert_with(|| IdleWorker {
                    manager_instance_id: worker.manager_instance_id.clone(),
                    since: now,
                });
            if idle.manager_instance_id != worker.manager_instance_id {
                idle.manager_instance_id
                    .clone_from(&worker.manager_instance_id);
                idle.since = now;
            }
        }
        self.idle.retain(|name, _| idle_now.contains(name.as_str()));

        let grace = Duration::from_secs(self.config.idle_grace_seconds);
        let mut eligible = self
            .idle
            .iter()
            .filter(|(_, idle)| now.saturating_duration_since(idle.since) >= grace)
            .map(|(name, idle)| (idle.since, name))
            .collect::<Vec<_>>();
        eligible.sort_unstable();
        let recommended: BTreeSet<_> = eligible
            .into_iter()
            .take(ready_workers.saturating_sub(self.config.min_workers))
            .map(|(_, name)| name.clone())
            .collect();

        for node in recommended.difference(&self.recommended) {
            let idle = &self.idle[node];
            info!(
                event = "sandboxd_scale_down_recommended",
                mode = "observe",
                node = %node,
                manager_instance_id = %idle.manager_instance_id,
                reason = "worker_empty_past_idle_grace",
                idle_seconds = now.saturating_duration_since(idle.since).as_secs(),
                idle_grace_seconds = self.config.idle_grace_seconds,
                ready_workers,
                min_workers = self.config.min_workers,
                "Sandboxd recommends scaling down an idle worker"
            );
        }
        for node in self.recommended.difference(&recommended) {
            log_withdrawal(node, "worker_or_pool_changed");
        }
        self.recommended = recommended;
    }
}

fn is_empty(worker: &NodeStatus) -> bool {
    worker.instance_count == 0
        && worker.active_boots == 0
        && worker.active_image_preparations == 0
        && worker.reservations.is_empty()
        && worker.instances.is_empty()
        && worker.committed == Some(Resources::default())
}

fn log_withdrawal(node: &str, reason: &'static str) {
    info!(
        event = "sandboxd_scale_down_withdrawn",
        mode = "observe",
        %node,
        reason,
        "Sandboxd withdrew a worker scale-down recommendation"
    );
}

#[cfg(test)]
mod tests {
    use openshell_sandboxd_proto::Reservation;

    use super::*;

    const GRACE: Duration = Duration::from_secs(30);

    fn observer() -> ScaleDownObserver {
        ScaleDownObserver::new(ScaleDownObservationConfig {
            idle_grace_seconds: GRACE.as_secs(),
            min_workers: 1,
        })
    }

    fn worker(name: &str) -> NodeStatus {
        NodeStatus {
            node_name: name.to_owned(),
            manager_instance_id: "manager".to_owned(),
            max_instances: 4,
            committed: Some(Resources::default()),
            ..NodeStatus::default()
        }
    }

    fn placement(phase: PlacementPhase, node: Option<&str>) -> SandboxPlacement {
        SandboxPlacement {
            sandbox_id: "sandbox".to_owned(),
            name: "sandbox".to_owned(),
            workspace: "workspace".to_owned(),
            spec: Vec::new(),
            phase,
            node: node.map(str::to_owned),
            generation: None,
            reservation_id: None,
            instance_id: None,
            route: None,
            fence_evidence: None,
            uid: None,
            gid: None,
            identity_source: None,
            image_digest: None,
            message: String::new(),
            updated_at_ms: 0,
            resource_version: 1,
        }
    }

    #[test]
    fn waits_for_empty_workers_and_keeps_the_pool_floor() {
        let mut observer = observer();
        let now = Instant::now();
        let workers = [worker("worker-b"), worker("worker-a")];
        observer.observe(now, &workers, &[]);
        observer.observe(
            now + GRACE.saturating_sub(Duration::from_secs(1)),
            &workers,
            &[],
        );
        assert!(observer.recommended.is_empty());

        observer.observe(now + GRACE, &workers, &[]);
        assert_eq!(
            observer.recommended,
            BTreeSet::from(["worker-a".to_owned()])
        );

        observer.observe(now + GRACE, &workers[1..], &[]);
        assert!(observer.recommended.is_empty());
    }

    #[test]
    fn skips_reservations_live_instances_retained_disks_and_placements() {
        let mut observer = observer();
        let now = Instant::now();
        let workers = [
            NodeStatus {
                reservations: vec![Reservation::default()],
                ..worker("reserved")
            },
            NodeStatus {
                instance_count: 1,
                ..worker("running")
            },
            NodeStatus {
                committed: Some(Resources {
                    disk_mib: 4096,
                    ..Resources::default()
                }),
                ..worker("retained-disk")
            },
            worker("pinned"),
        ];
        let stopped = [placement(PlacementPhase::Stopped, Some("pinned"))];
        observer.observe(now, &workers, &stopped);
        observer.observe(now + GRACE, &workers, &stopped);
        assert!(observer.recommended.is_empty());
    }

    #[test]
    fn restarts_the_grace_period_after_new_demand_or_daemon_restart() {
        let mut observer = observer();
        let now = Instant::now();
        let mut workers = [worker("idle"), worker("spare")];
        observer.observe(now, &workers, &[]);
        observer.observe(now + GRACE, &workers, &[]);
        assert!(observer.recommended.contains("idle"));

        let pending = [placement(PlacementPhase::Placing, None)];
        observer.observe(now + GRACE, &workers, &pending);
        assert!(observer.recommended.is_empty());
        observer.observe(now + GRACE, &workers, &[]);
        assert!(observer.recommended.is_empty());

        workers[0].manager_instance_id = "replacement".to_owned();
        observer.observe(now + GRACE * 2, &workers, &[]);
        assert_eq!(observer.recommended, BTreeSet::from(["spare".to_owned()]));
    }
}
