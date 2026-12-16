# SPDX-License-Identifier: Apache-2.0

# A feature on a k3s base (apply-feature.nix): its `kubernetes` block's
# manifests, or a HelmChart for its chart, in k3s's auto-apply directory,
# its images for k3s to import, units that wait for its workloads and run
# its `setup` once, and its gateway settings and chart values as one Helm
# values file that openshell-k3s.yaml applies.
{
  pkgs,
  unit,
  airgapImage,
  helmGatewayConfig,
}:
{
  name,
  kubernetes,
  gateway,
  containerImage,
}:
let
  lib = pkgs.lib;
  namespace = kubernetes.namespace or null;
  manifests = kubernetes.manifests or [ ];
  chart = kubernetes.chart or null;
  ready = kubernetes.ready or [ ];
  setup = kubernetes.setup or null;
  kubectl = "/usr/local/bin/k3s kubectl";
  manifestDir = "var/lib/rancher/k3s/server/manifests";
  chartFile = "openshell-test-${name}.tgz";

  # k3s applies each file on its own, in no set order, so a manifest's
  # namespace goes first in its file. `@image@` names the fixture's pinned
  # image, which k3s imports, so the manifest can't drift from the pin.
  render =
    index: manifest:
    pkgs.runCommand "openshell-test-${name}-${toString index}.yaml" { } ''
      {
        ${lib.optionalString (namespace != null) ''
          printf 'apiVersion: v1\nkind: Namespace\nmetadata:\n  name: %s\n---\n' ${lib.escapeShellArg namespace}
        ''}
        sed ${
          lib.optionalString (containerImage != null) "-e 's|@image@|${containerImage.ref}|g'"
        } -e "" ${manifest}
      } > "$out"
      if grep -q '@image@' "$out"; then
        echo "openshell-test-${name}: a manifest names @image@, but the feature has no container image" >&2
        exit 1
      fi
    '';
  helmChart = pkgs.writeText "openshell-test-${name}-chart.yaml" (
    builtins.toJSON {
      apiVersion = "helm.cattle.io/v1";
      kind = "HelmChart";
      metadata = {
        name = "openshell-test-${name}";
        namespace = "kube-system";
      };
      spec = {
        chart = "https://%{KUBERNETES_API}%/static/charts/${chartFile}";
        targetNamespace = namespace;
        createNamespace = true;
        valuesContent = builtins.toJSON (chart.values or { });
      };
    }
  );
  workloadFiles =
    if chart != null then
      [
        {
          path = "var/lib/rancher/k3s/server/static/charts/${chartFile}";
          src = "${chart.src}";
          mode = "0644";
        }
        {
          path = "${manifestDir}/openshell-test-${name}.yaml";
          src = "${helmChart}";
          mode = "0600";
        }
      ]
    else
      lib.imap0 (index: manifest: {
        path = "${manifestDir}/openshell-test-${name}-${toString index}.yaml";
        src = "${render index manifest}";
        mode = "0600";
      }) manifests;

  # Gateway settings and chart values, as JSON (valid YAML; Helm rejects the
  # %YAML directive pkgs.formats.yaml writes).
  helmValues = lib.recursiveUpdate (kubernetes.values or { }) (
    lib.optionalAttrs (gateway != { }) { gatewayConfig = helmGatewayConfig gateway; }
  );
  valuesFile = lib.optional (helmValues != { }) {
    path = "etc/openshell-test/helm-values.d/${name}.yaml";
    src = "${pkgs.writeText "${name}-helm-values.yaml" (builtins.toJSON helmValues)}";
    mode = "0644";
  };

  readyUnit = "tmachine-k3s-${name}.service";
  # A workload may not exist yet: k3s applies manifests after it starts.
  waitFor = workload: ''
    ExecStart=/bin/sh -c 'until ${kubectl} --namespace ${namespace} get ${workload} >/dev/null 2>&1; do sleep 2; done'
    ExecStart=${kubectl} --namespace ${namespace} rollout status ${workload} --timeout=600s
  '';
  readyUnits = lib.optional (ready != [ ]) (unit {
    name = readyUnit;
    requiredBy = [ "tmachine-ready.target" ];
    text = ''
      [Unit]
      Description=Wait for the ${name} fixture in k3s
      Requires=tmachine-ready-k3s.service
      After=tmachine-ready-k3s.service
      Before=tmachine-ready.target

      [Service]
      Type=oneshot
      RemainAfterExit=yes
      TimeoutStartSec=${toString (60 + 660 * builtins.length ready)}
      Environment=KUBECONFIG=/etc/rancher/k3s/k3s.yaml
      ${lib.concatMapStrings waitFor ready}
    '';
  });
  # Runs once per disk: the install disk keeps the marker for the test
  # session.
  setupPath = "usr/local/libexec/openshell-test/k3s-setup-${name}";
  setupDone = "/var/lib/openshell-test/k3s-setup-${name}.done";
  setupUnits = lib.optional (setup != null) (unit {
    name = "tmachine-k3s-${name}-setup.service";
    requiredBy = [ "tmachine-ready.target" ];
    text = ''
      [Unit]
      Description=Set up the ${name} fixture in k3s
      ConditionPathExists=!${setupDone}
      Requires=tmachine-ready-k3s.service ${lib.optionalString (ready != [ ]) readyUnit}
      After=tmachine-ready-k3s.service ${lib.optionalString (ready != [ ]) readyUnit}
      Before=tmachine-ready.target

      [Service]
      Type=oneshot
      RemainAfterExit=yes
      TimeoutStartSec=600
      Environment=KUBECONFIG=/etc/rancher/k3s/k3s.yaml
      ExecStart=/${setupPath}
      ExecStartPost=/bin/mkdir -p ${builtins.dirOf setupDone}
      ExecStartPost=/bin/touch ${setupDone}
    '';
  });
in
{
  problems =
    lib.optional (
      manifests != [ ] && chart != null
    ) "kubernetes has both manifests and a chart; give one"
    ++ lib.optional (
      namespace == null && (chart != null || ready != [ ])
    ) "kubernetes.namespace is needed for a chart or ready workloads";
  files =
    workloadFiles
    ++ valuesFile
    ++ lib.optional (setup != null) {
      path = setupPath;
      src = "${setup}";
      mode = "0755";
    };
  units = readyUnits ++ setupUnits;
  images = map airgapImage (
    lib.optional (containerImage != null && kubernetes != { }) containerImage
    ++ kubernetes.images or [ ]
  );
}
