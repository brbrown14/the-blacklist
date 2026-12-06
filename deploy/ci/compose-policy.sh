#!/bin/sh
# Compose policy check (CI; docs/08-ops-legal-trust/security.md):
#   - only `caddy` publishes ports;
#   - no service mounts the Docker socket;
#   - no service is privileged; every service drops all capabilities, has a
#     read-only root filesystem, no-new-privileges and a memory limit
#     (one-shot jobs are exempt from the memory limit);
#   - no `env_file`, and no secret-looking value in `environment`;
#   - app, data, model and obs networks are internal.
# Needs docker compose and jq:  sh deploy/ci/compose-policy.sh
set -eu

FILE="${1:-deploy/docker-compose.yml}"
JSON="$(docker compose -f "$FILE" --profile tools --profile teacher --profile train --profile obs-logs config --format json)"

fail=0
check() {
    # $1 = message, $2 = jq filter that prints offending names
    bad="$(printf '%s' "$JSON" | jq -r "$2")"
    if [ -n "$bad" ]; then
        echo "POLICY: $1:"
        echo "$bad" | sed 's/^/  - /'
        fail=1
    fi
}

check "only caddy may publish ports" \
    '.services | to_entries[] | select(.key != "caddy" and ((.value.ports // []) | length > 0)) | .key'
check "the Docker socket must not be mounted" \
    '.services | to_entries[] | select([.value.volumes[]? | .source? // "" | test("docker\\.sock")] | any) | .key'
check "no privileged services" \
    '.services | to_entries[] | select(.value.privileged == true) | .key'
check "cap_drop: [ALL] is required" \
    '.services | to_entries[] | select(((.value.cap_drop // []) | index("ALL")) == null) | .key'
check "read_only: true is required" \
    '.services | to_entries[] | select(.value.read_only != true) | .key'
check "no-new-privileges is required" \
    '.services | to_entries[] | select([.value.security_opt[]? | test("no-new-privileges")] | any | not) | .key'
check "a memory limit is required" \
    '.services | to_entries[] | select(.key != "migrate" and .key != "db-roles" and .key != "cli") | select(.value.deploy.resources.limits.memory == null) | .key'
check "env_file is not allowed (bb-core rejects unknown BB_ variables; secrets are files)" \
    '.services | to_entries[] | select(.value.env_file != null) | .key'
# shellcheck disable=SC2016 # $s is a jq variable
check "secrets must be files, not environment values" \
    '.services | to_entries[] | .key as $s | (.value.environment // {}) | to_entries[] | select((.key | test("PASSWORD|SECRET|TOKEN|_KEY$"; "i")) and (.key | test("_FILE$|_DIR$") | not)) | "\($s): \(.key)"'
check "app, data, model and obs must be internal networks" \
    '.networks | to_entries[] | select(.key == "app" or .key == "data" or .key == "model" or .key == "obs") | select(.value.internal != true) | .key'
check "only root-needing services may run as root" \
    '.services | to_entries[] | select(.key != "alloy" and .key != "nvidia-exporter") | select((.value.user // "") == "" or (.value.user | test("^0(:|$)"))) | .key'

if [ "$fail" -ne 0 ]; then
    echo "compose policy check FAILED"
    exit 1
fi
echo "compose policy check passed"
