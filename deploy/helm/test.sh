#!/bin/sh
# Lints the chart, renders it and checks the objects against the Kubernetes schemas. Needs Docker.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
helm="alpine/helm:3.18.6@sha256:c6d8088ddb279625a2e1ca3b08b22c18c946d1f65c8b810f28f1597435a1134c"
kubeconform="ghcr.io/yannh/kubeconform:v0.7.0@sha256:85dbef6b4b312b99133decc9c6fc9495e9fc5f92293d4ff3b7e1b30f5611823c"
run() { docker run --rm -v "$here:/h:ro" "$helm" "$@"; }
set_image="image.repository=registry.example/heptgon"

run lint --strict /h/heptgon --set "$set_image" --set config=x
run template gw /h/heptgon --set "$set_image" --set config='node: {}' \
    --set existingSecret=gw-secrets > "$work/all.yaml"
docker run --rm -i "$kubeconform" -strict -summary - < "$work/all.yaml"
for line in 'replicas: 1' 'readOnlyRootFilesystem: true' 'runAsNonRoot: true' \
    'automountServiceAccountToken: false' 'secretName: gw-secrets'; do
    grep -q "$line" "$work/all.yaml" || { echo "FAIL: no '$line'" >&2; exit 1; }
done
# Without a choice the chart uses the image of its release.
version=$(sed -n 's/^appVersion: "\(.*\)"$/\1/p' "$here/heptgon/Chart.yaml")
run template gw /h/heptgon --set config=x > "$work/default.yaml"
grep -q "image: \"ghcr.io/gonsters/heptgon:$version\"" "$work/default.yaml" \
    || { echo "FAIL: the default image is not that of $version" >&2; exit 1; }
! run template gw /h/heptgon --set config=x --set image.repository= >/dev/null 2>&1 || { echo "FAIL: renders without an image" >&2; exit 1; }
! run template gw /h/heptgon --set "$set_image" >/dev/null 2>&1 || { echo "FAIL: renders without a config" >&2; exit 1; }
echo "helm chart: passed"
