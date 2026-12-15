# SPDX-License-Identifier: Apache-2.0

import unittest

from controller import CapacityDemand, PoolState, scale_out


class FakePool:
    def __init__(self) -> None:
        self.target = 1
        self.can_resize = True
        self.requests = []

    def get_pool_state(self) -> PoolState:
        return PoolState(self.target, self.can_resize)

    def set_target_size(self, expected: int, target: int) -> bool:
        if expected != self.target:
            return False
        self.requests.append((expected, target))
        self.target = target
        return True


class ScaleOutTest(unittest.TestCase):
    def test_restart_reads_existing_resize_target(self) -> None:
        pool = FakePool()
        waiting = CapacityDemand(ready_workers=1, waiting_sandboxes=1, desired_workers=2)
        self.assertEqual(scale_out(pool, waiting, 3), 'requested')
        self.assertEqual(scale_out(pool, waiting, 3), 'target_satisfied')
        self.assertEqual(pool.requests, [(1, 2)])

    def test_waits_for_requested_worker_before_growing_again(self) -> None:
        pool = FakePool()
        waiting = CapacityDemand(ready_workers=1, waiting_sandboxes=8, desired_workers=3)
        self.assertEqual(scale_out(pool, waiting, 3), 'requested')
        self.assertEqual(scale_out(pool, waiting, 3), 'workers_starting')
        self.assertEqual(scale_out(pool, CapacityDemand(2, 8, 3), 3), 'requested')
        self.assertEqual(pool.requests, [(1, 2), (2, 3)])

    def test_no_mutation_at_limit_when_idle_or_while_pool_is_busy(self) -> None:
        pool = FakePool()
        self.assertEqual(scale_out(pool, CapacityDemand(1, 0, 1), 3), 'idle')
        self.assertEqual(scale_out(pool, CapacityDemand(1, 2, 2), 1), 'target_satisfied')
        pool.can_resize = False
        self.assertEqual(scale_out(pool, CapacityDemand(1, 2, 2), 3), 'pool_busy')
        self.assertEqual(pool.requests, [])
