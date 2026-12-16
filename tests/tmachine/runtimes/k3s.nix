# SPDX-License-Identifier: Apache-2.0

{
  pkgs,
  guestInputs,
  mkLayer,
  unit,
}:
let
  lib = pkgs.lib;
  # A pinned image on the inputs disk for k3s to import.
  airgapImage = image: {
    path = "k3s-airgap-images/${image.name}.zst";
    src = image;
    zstd = true;
  };

  # Gateway tables ({ openshell.gateway.otlp = { endpoint = ...; agent.enabled
  # = true; }; }) as the chart's `gatewayConfig` takes them: one entry per
  # TOML table, keyed by its dotted name ({ "openshell.gateway.otlp" = {
  # endpoint = ...; }; "openshell.gateway.otlp.agent" = { enabled = true; }; }).
  helmGatewayConfig =
    let
      go =
        prefix: attrs:
        let
          tables = lib.filterAttrs (_: builtins.isAttrs) attrs;
          keys = lib.filterAttrs (_: v: !builtins.isAttrs v) attrs;
        in
        lib.optionalAttrs (keys != { }) { ${prefix} = keys; }
        // lib.concatMapAttrs (
          key: value: go (if prefix == "" then key else "${prefix}.${key}") value
        ) tables;
    in
    go "";

  # The k3s base's images, on its inputs disk; k3s imports them from
  # agent/images/ at startup.
  k3sImages = [
    {
      path = "k3s-airgap-images/k3s-airgap-images.tar.zst";
      src = guestInputs.k3sAirgapImages;
    }
  ]
  ++ map airgapImage (
    [
      guestInputs.agentSandboxImage
      guestInputs.postgresImage
      guestInputs.openbaoImage
    ]
    ++ guestInputs.spireImages
    ++ map (release: release.image) (builtins.attrValues guestInputs.agentSandboxReleases)
  );

  baseK3s = mkLayer {
    name = "base-k3s";
    distro = "ubuntu";
    nativeBuildInputs = [
      pkgs.gnutar
      pkgs.gzip
      pkgs.yq-go
    ];
    extraBuild = ''
      mkdir -p extracted
      tar -xzf "${guestInputs.helmArchive}" -C extracted "${guestInputs.helmArchiveMember}"
      # dockerTools.pullImage produces a docker-archive tagged by name:tag without
      # the multi-arch manifest-list index digest; strip the index digest here so
      # kubelet resolves the pre-imported image offline.
      sed -E 's/@sha256:[0-9a-f]+//g' "${../../support/kube/fixtures/postgres.yaml}" > postgres.yaml
      # The same for the SPIRE chart's chainguard/bash, which guest-inputs.nix
      # (spireImages) saves as :latest.
      yq '."spire-agent".fsGroupFix.image.tag = "latest" | ."spire-agent".socketAlternate.image.tag = "latest"' \
        "${../../../deploy/helm/openshell/ci/values-spire-broker-stack.yaml}" > spire-values.yaml
    '';
    spec = {
      dirs = map (path: { inherit path; }) [
        "etc/rancher/k3s"
        "var/lib/rancher/k3s/agent/images"
      ];
      files = [
        {
          path = "usr/local/bin/k3s";
          src = "${guestInputs.k3sBinary}";
          mode = "0755";
        }
        {
          path = "usr/local/bin/helm";
          src = "extracted/${guestInputs.helmArchiveMember}";
          mode = "0755";
        }
        {
          path = "var/lib/openshell/k3s/agent-sandbox.yaml";
          src = "${guestInputs.agentSandboxManifest}";
        }
      ]
      ++ lib.mapAttrsToList (name: release: {
        path = "var/lib/openshell/k3s/agent-sandbox-${name}.yaml";
        src = "${release.manifest}";
      }) guestInputs.agentSandboxReleases
      ++ [
        {
          path = "var/lib/openshell/k3s/openbao.tgz";
          src = "${guestInputs.openbaoChart}";
        }
        {
          path = "var/lib/openshell/k3s/openbao-values.yaml";
          src = "${../../support/kube/fixtures/openbao-values.yaml}";
        }
        {
          path = "var/lib/openshell/k3s/postgres.yaml";
          src = "postgres.yaml";
        }
        {
          path = "var/lib/openshell/k3s/spire.tgz";
          src = "${guestInputs.spireChart}";
        }
        {
          path = "var/lib/openshell/k3s/spire-crds.tgz";
          src = "${guestInputs.spireCrdsChart}";
        }
        {
          path = "var/lib/openshell/k3s/spire-values.yaml";
          src = "spire-values.yaml";
        }
      ];
      symlinks = [
        {
          path = "usr/local/bin/kubectl";
          target = "k3s";
        }
        {
          path = "usr/local/bin/crictl";
          target = "k3s";
        }
        {
          path = "usr/local/bin/ctr";
          target = "k3s";
        }
      ];
    };
    units = [
      (unit {
        name = "k3s.service";
        wantedBy = [ "multi-user.target" ];
        text = ''
          [Unit]
          Description=Lightweight Kubernetes
          Documentation=https://k3s.io
          Wants=network-online.target tmachine-inputs.service
          After=network-online.target tmachine-inputs.service

          [Service]
          Type=notify
          KillMode=process
          Delegate=yes
          LimitNOFILE=1048576
          LimitNPROC=infinity
          LimitCORE=infinity
          TasksMax=infinity
          TimeoutStartSec=0
          Restart=always
          RestartSec=5s
          ExecStartPre=-/sbin/modprobe br_netfilter
          ExecStartPre=-/sbin/modprobe overlay
          ExecStart=/usr/local/bin/k3s server --disable=servicelb --disable=traefik

          [Install]
          WantedBy=multi-user.target
        '';
      })
      (unit {
        name = "tmachine-ready-k3s.service";
        requiredBy = [ "tmachine-ready.target" ];
        text = ''
          [Unit]
          Description=Wait for K3s node readiness
          After=k3s.service
          Wants=k3s.service
          Before=tmachine-ready.target

          [Service]
          Type=oneshot
          RemainAfterExit=yes
          TimeoutStartSec=180
          ExecStart=/bin/sh -c 'for _ in $(seq 1 60); do /usr/local/bin/k3s kubectl wait --for=condition=Ready node --all --timeout=10s >/dev/null 2>&1 && exit 0; sleep 2; done; exit 1'
        '';
      })
    ];
  };
in
{
  inherit
    k3sImages
    baseK3s
    airgapImage
    helmGatewayConfig
    ;
  # A feature's `kubernetes` block on a k3s base (apply-feature.nix).
  fixture = import ./k3s-fixture.nix {
    inherit
      pkgs
      unit
      airgapImage
      helmGatewayConfig
      ;
  };
}
