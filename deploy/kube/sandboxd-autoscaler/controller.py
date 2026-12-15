# SPDX-License-Identifier: Apache-2.0

"""OpenShell Cluster Autoscaler for sandboxd worker pools."""

import json
import os
import re
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol
from urllib.parse import urlparse
from urllib.request import HTTPRedirectHandler, Request, build_opener


@dataclass(frozen=True)
class PoolState:
    target: int
    can_resize: bool


class NodePoolProvider(Protocol):
    def get_pool_state(self) -> PoolState: ...

    def set_target_size(self, expected: int, target: int) -> bool: ...


@dataclass(frozen=True)
class CapacityDemand:
    ready_workers: int
    waiting_sandboxes: int
    desired_workers: int


def scale_out(provider: NodePoolProvider, demand: CapacityDemand, max_workers: int) -> str:
    if demand.waiting_sandboxes == 0:
        return 'idle'
    pool = provider.get_pool_state()
    target = min(demand.desired_workers, max_workers)
    if target <= pool.target:
        return 'target_satisfied'
    if not pool.can_resize:
        return 'pool_busy'
    # Give a newly requested worker a chance to register before adding another.
    if pool.target > demand.ready_workers:
        return 'workers_starting'
    if provider.set_target_size(pool.target, min(pool.target + 1, target)):
        return 'requested'
    return 'pool_changed'


def log(event: str, **values: object) -> None:
    print(json.dumps({'event': event, **values}, sort_keys=True), flush=True)


class Gateway:
    def __init__(self) -> None:
        self.address = os.environ['OCA_GATEWAY_ADDRESS']
        self.authority = os.environ['OCA_GATEWAY_AUTHORITY']
        self.tls = Path(os.environ.get('OCA_GATEWAY_TLS_DIR', '/var/run/oca/tls'))

    def demand(self) -> CapacityDemand:
        result = subprocess.run(
            [
                'grpcurl', '-max-time', '10', '-authority', self.authority,
                '-cacert', str(self.tls / 'ca.crt'),
                '-cert', str(self.tls / 'tls.crt'), '-key', str(self.tls / 'tls.key'),
                '-protoset', '/app/gateway.protoset', '-d', '{}', self.address,
                'openshell.v1.OpenShell/GetSandboxCapacityDemand',
            ],
            check=True,
            capture_output=True,
            text=True,
            timeout=12,
        )
        demand = json.loads(result.stdout)
        return CapacityDemand(
            demand.get('readyWorkers', 0),
            demand.get('waitingSandboxes', 0),
            demand.get('desiredWorkers', 0),
        )


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


HTTP = build_opener(NoRedirect())
METADATA = 'http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token'


def request(url: str, headers: dict[str, str], data: bytes | None = None) -> dict:
    with HTTP.open(Request(url, headers=headers, data=data), timeout=12) as response:
        return json.load(response)


class GkeNodePool:
    def __init__(self) -> None:
        self.project = os.environ['GKE_PROJECT']
        region = os.environ['GKE_REGION']
        self.zone = os.environ['GKE_WORKER_ZONE']
        cluster = os.environ['GKE_CLUSTER']
        self.name = os.environ['GKE_WORKER_POOL']
        for value in (self.project, region, self.zone, cluster, self.name):
            if not re.fullmatch(r'[a-z0-9][-a-z0-9]*', value):
                raise ValueError('Invalid GKE resource identifier')
        self.path = (
            f'https://container.googleapis.com/v1/projects/{self.project}/locations/{region}'
            f'/clusters/{cluster}/nodePools/{self.name}'
        )
        self.token = ''
        self.token_expiry = 0.0

    def api(self, url: str, body: dict | None = None) -> dict:
        now = time.monotonic()
        if now >= self.token_expiry:
            credential = request(METADATA, {'Metadata-Flavor': 'Google'})
            self.token = credential['access_token']
            self.token_expiry = now + max(0, min(240, int(credential['expires_in']) - 20))
        headers = {'Authorization': f'Bearer {self.token}'}
        if body is None:
            return request(url, headers)
        headers['Content-Type'] = 'application/json'
        return request(url, headers, json.dumps(body).encode())

    def get_pool_state(self) -> PoolState:
        pool = self.api(self.path)
        if pool.get('autoscaling', {}).get('enabled'):
            raise ValueError('GKE Cluster Autoscaler owns this worker pool')
        groups = pool.get('instanceGroupUrls', [])
        if pool.get('locations') != [self.zone] or len(groups) != 1:
            raise ValueError('The GKE provider requires one worker zone and instance group')
        group = urlparse(groups[0]).path
        prefix = f'/compute/v1/projects/{self.project}/zones/{self.zone}/instanceGroupManagers/'
        if not group.startswith(prefix) or not re.fullmatch(r'[a-z0-9][-a-z0-9]*', group[len(prefix):]):
            raise ValueError('Unexpected managed instance group for the worker pool')
        manager = self.api('https://compute.googleapis.com' + group)
        stable = pool.get('status') == 'RUNNING' and manager.get('status', {}).get('isStable') is True
        return PoolState(int(manager['targetSize']), stable)

    def set_target_size(self, expected: int, target: int) -> bool:
        if target <= expected:
            raise ValueError('The GKE provider accepts scale-out only')
        current = self.get_pool_state()
        if current.target != expected or not current.can_resize:
            return False
        operation = self.api(self.path + ':setSize', {'nodeCount': target})
        log('oca_resize_requested', pool=self.name, current=expected, target=target,
            operation=operation.get('name'))
        return True


def run() -> None:
    providers = {'gke': GkeNodePool}
    provider = providers[os.environ['OCA_PROVIDER']]()
    max_workers = int(os.environ['OCA_MAX_WORKERS'])
    if max_workers < 1:
        raise ValueError('OCA_MAX_WORKERS must be positive')
    gateway = Gateway()
    readiness = Path('/tmp/oca-ready')
    previous = None
    delay = 3
    while True:
        try:
            demand = gateway.demand()
            result = scale_out(provider, demand, max_workers)
            readiness.touch()
            if (demand, result) != previous or result == 'requested':
                log('oca_reconcile', ready_workers=demand.ready_workers,
                    waiting_sandboxes=demand.waiting_sandboxes,
                    desired_workers=demand.desired_workers, result=result, scale_in='observe')
                previous = demand, result
            delay = 3
        except subprocess.CalledProcessError as error:
            log('oca_gateway_unavailable', status=error.stderr.strip())
            readiness.unlink(missing_ok=True)
            delay = min(30, delay * 2)
        except (OSError, ValueError, KeyError, subprocess.TimeoutExpired) as error:
            log('oca_reconcile_failed', error=str(error))
            readiness.unlink(missing_ok=True)
            delay = min(30, delay * 2)
        time.sleep(delay)


if __name__ == '__main__':
    run()
