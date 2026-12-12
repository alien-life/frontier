#!/usr/bin/env bash
set -euo pipefail

DATA_DIR="/data"
GW_DIR="${DATA_DIR}/gw"
GWM_DIR="${DATA_DIR}/gw-manifest"
UPSTREAM_HOST="${FRONTIER_UPSTREAM_HOST:-server}"

# Wait briefly for DNS resolution of the game server container
SERVER_IP=""
for _ in $(seq 1 30); do
    SERVER_IP="$(getent ahostsv4 "${UPSTREAM_HOST}" 2>/dev/null | awk 'NR==1{print $1}' || true)"
    [ -n "${SERVER_IP}" ] && break
    sleep 0.5
done
[ -n "${SERVER_IP}" ] || { echo "gateway: could not resolve upstream host ${UPSTREAM_HOST}" >&2; exit 1; }

echo "gateway: starting frontier-gateway -> upstream ${SERVER_IP}:18080 (notice 18090)"

exec /usr/local/bin/frontier-gateway serve \
    --listen "0.0.0.0:${FRONTIER_GATEWAY_PORT:-18443}" \
    --state "${GW_DIR}" \
    --manifest "${GWM_DIR}" \
    --site-key "@${GW_DIR}/site_pubkey.txt" \
    --upstream "${SERVER_IP}" \
    --funnel-port "${FRONTIER_FUNNEL_PORT:-18080}" \
    --notice-port "${FRONTIER_NOTICE_PORT:-18090}"
