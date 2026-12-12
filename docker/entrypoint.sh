#!/usr/bin/env bash
set -euo pipefail

BASE_DIR="/rpcs3/destiny_re"
OVL_DIR="/rpcs3/XeniaDestiny/server"
DATA_DIR="/data"
STATE_DIR="${DATA_DIR}/state"
RUN_DIR="${DATA_DIR}/run"
COMPOSED_DIR="${DATA_DIR}/composed"

mkdir -p "${STATE_DIR}" "${RUN_DIR}" "${COMPOSED_DIR}"

# The gateway's fixed address on the stack's private network (docker-compose.yml)
GW_IP="${FRONTIER_GATEWAY_IP:-}"

SETTINGS_OUT="${COMPOSED_DIR}/settings_frontier.txt"
RULES_OUT="${COMPOSED_DIR}/rules_frontier.json"

emit_file() {
    local f="$1"
    if [ -f "$f" ]; then
        printf '\n# ---- %s\n' "$f"
        cat "$f"
    else
        echo "entrypoint: warning: missing layer file $f" >&2
    fi
}

{
    echo "# Composed by Frontier docker entrypoint at $(date -u +%FT%TZ)"
    emit_file "${OVL_DIR}/settings_x360.txt"
    emit_file "${BASE_DIR}/play/server_settings.txt"
    emit_file "${BASE_DIR}/play/sandbox_settings.txt"
    emit_file "${BASE_DIR}/play/patrol_settings.txt"
    emit_file "${OVL_DIR}/settings_crucible_x360.txt"
    emit_file "${OVL_DIR}/settings_earth_x360.txt"
    emit_file "${OVL_DIR}/settings_bounties_x360.txt"

    LAYERS_FILE="${FRONTIER_LAYERS_FILE:-/etc/frontier/default_layers.txt}"
    if [ -f "${LAYERS_FILE}" ]; then
        while IFS= read -r line; do
            line="${line%%#*}"
            line="$(printf '%s' "$line" | tr -d '[:space:]')"
            [ -n "$line" ] || continue
            emit_file "${OVL_DIR}/layers/${line}"
        done < "${LAYERS_FILE}"
    fi

    if [ -n "${FRONTIER_EXTRA_LAYERS:-}" ]; then
        IFS=',' read -ra EXTRA <<< "${FRONTIER_EXTRA_LAYERS}"
        for lf in "${EXTRA[@]}"; do
            lf="$(printf '%s' "$lf" | tr -d '[:space:]')"
            [ -n "$lf" ] || continue
            emit_file "${OVL_DIR}/layers/${lf}"
        done
    fi

    printf '\n# ---- container runtime overrides\n'
    # sign-on reads the manifest's GUID from the file the content-manifest rule serves (the one built from the player's disc)
    echo "signon.manifest_file=\"${DATA_DIR}/manifest/manifest_en_x360.pb\""
    echo "bap-gateway.ws_persist=true"
    echo "bap-gateway.ws_state_file=\"${STATE_DIR}/accounts.json\""
    if [ -n "${GW_IP}" ]; then
        echo "bap-gateway.xdr_notice={\"host\": \"${FRONTIER_BIND_ADDR:-0.0.0.0}\", \"port\": ${FRONTIER_NOTICE_PORT:-18090}, \"identity_from\": [\"${GW_IP}\"], \"require_identity\": true}"
    else
        echo "bap-gateway.xdr_notice={\"host\": \"${FRONTIER_BIND_ADDR:-0.0.0.0}\", \"port\": ${FRONTIER_NOTICE_PORT:-18090}}"
    fi
    echo "bap-gateway.xdr_fr3_world+={\"file\": \"${STATE_DIR}/fr3_world.json\"}"
    echo "bap-gateway.xdr_fr5_fair+={\"ledger\": \"${STATE_DIR}/fairplay\", \"career\": \"${STATE_DIR}/crucible_career.json\", \"file\": \"${STATE_DIR}/fairplay/findings.jsonl\"}"
    echo "bap-gateway.xdr_p8+={\"balance\": {\"ratings\": \"${STATE_DIR}/crucible_ratings.json\", \"k\": 24}, \"host\": {\"margin\": 25, \"file\": \"${STATE_DIR}/crucible_links.json\"}}"

    if [ -n "${FRONTIER_EXTRA_SETTINGS:-}" ]; then
        printf '\n# ---- FRONTIER_EXTRA_SETTINGS\n%s\n' "${FRONTIER_EXTRA_SETTINGS}"
    fi
} > "${SETTINGS_OUT}"

python3 "${OVL_DIR}/make_rules.py" \
    --base "${BASE_DIR}/server/rules.json" \
    --patch "${OVL_DIR}/rules_patch_x360.json" \
    --settings "${SETTINGS_OUT}" \
    --out "${RULES_OUT}"

if [ ! -f "${DATA_DIR}/manifest/manifest_en_x360.pb" ]; then
    echo "entrypoint: notice: no disc manifest yet — drop your .iso at http://localhost:8360 or in Frontier Launcher" >&2
fi

# Who may say which player a connection belongs to: the gateway only. The server compares the peer's address with this list
# exactly (single addresses, no ranges), so docker-compose.yml gives the gateway a fixed one. With it set, a connection that
# does not come from the gateway with an identity line is refused. Without it (the image run by hand) only loopback is believed.
if [ -z "${SRE_IDENTITY_FROM:-}" ]; then
    if [ -n "${GW_IP}" ]; then
        export SRE_IDENTITY_FROM="${GW_IP}"
        export SRE_IDENTITY_REQUIRED="${SRE_IDENTITY_REQUIRED:-1}"
    else
        export SRE_IDENTITY_FROM="127.0.0.1"
        echo "entrypoint: notice: FRONTIER_GATEWAY_IP is not set - identity lines are believed from 127.0.0.1 only" >&2
    fi
fi

cd "${BASE_DIR}/server"
export FRONTIER_CONTENT_ROOT="${BASE_DIR}"
export XDR_SRV_SETTINGS="${SETTINGS_OUT}"
export XDR_RULES_PREBUILT=1

exec /usr/local/bin/frontier-server \
    --rules "${RULES_OUT}" \
    --run-dir "${RUN_DIR}" \
    --addr "${FRONTIER_BIND_ADDR:-0.0.0.0}" \
    --direct-udp "" \
    "$@"
