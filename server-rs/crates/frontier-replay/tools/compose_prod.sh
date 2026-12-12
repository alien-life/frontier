#!/bin/bash
# Composes prod-like Python server settings for local replay runs (NOTES_V3 V3-2), the way tools/aws/xdr_aws.sh composes a world
# (XDR_AWS_SEED=world with research/release/alpha_deploy.conf WORLD_ENV: SOCIAL=1 PF=1 VENUS=off + the extra layers), WITHOUT running
# xdr_aws.sh: play_x360.sh --dry-run only composes (starts nothing). Admin and site-status layers are left out (control dir / SSM).
#   compose_prod.sh <out dir>      -> <out dir>/settings_prod.txt (paths are /rpcs3/... container paths, see py_server.sh)
#   compose_prod.sh <out dir> staging -> <out dir>/settings_staging.txt: research/release/staging_deploy.conf's WORLD_ENV layers instead
#                                    (+ wall_staging, chat_commands; no prod_consoles; admins left out as above) (G1 2026-10-28)
set -euo pipefail
OUT="$(mkdir -p "$1" && cd "$1" && pwd)"
FLAVOR="${2:-prod}"
XD="$(cd "$(dirname "$0")/../../../.." && pwd)"          # XeniaDestiny
ROOT="$(cd "$XD/.." && pwd)"
grep -v '^bap-gateway\.ws_state_file' "$ROOT/destiny_re/remote/coop_rules.txt" > "$OUT/coop_rules.txt"
printf '\n# ---- xdr_aws.sh world, social\nbap-gateway.ah_shared_instance=true\nbap-gateway.ah_mm_host=true\nbap-gateway.ah_release_requester_only=true\nbap-gateway.ah_mm_regroup=true\nbap-gateway.ah_shared_claims="handoff"\nbap-gateway.ah_heir_guard=true\nbap-gateway.ah_stranger_share_rows=["pvp"]\ndemonware-lobby.find_sessions="others"\ndemonware-lobby.find_match="activity"\ndemonware-lobby.find_wait=15\n' >> "$OUT/coop_rules.txt"
printf '\n# ---- xdr_aws.sh world, social: roster\nbap-gateway.xdr_handlers+=["roster_x360.py"]\nbap-gateway.xdr_roster={}\n' >> "$OUT/coop_rules.txt"
printf '# ---- xdr_aws.sh world: fireteam broker (PF=1)\nbap-gateway.xdr_fireteam={"size": 8, "open_slots": true, "join": "open", "colocated_reserve": true, "broker": {"bind": "auto", "port": 18360, "secret_file": "/rpcs3/destiny_re/server/state/broker_secret", "host_xuid": null, "settle_s": 20, "deny": [], "auto_invite": false, "orbit_invites": true}}\n' > "$OUT/world_override.txt"
L="$XD/server/layers"
layers=( --layer "$OUT/coop_rules.txt" --layer "$L/fireteam.txt" --layer "$OUT/world_override.txt"
         --layer "$L/pt1018_fixes.txt" --layer "$L/loot_share.txt" --layer "$L/omnigul_thralls.txt" --layer "$L/sp1020_fixes.txt"
         --layer "$L/venus_off.txt" )
extra=( moon moon_beacons moon_raid moon_raid_loot moon_loot moon_day moon_events moon_infiltrate raid_netops moon_hellmouth_jump
        vendor_prices wall cave_event moon_share drop_rejoin st8_stranger_guard prod_consoles raid_first strike_levels nightfall_loot
        default_shader chat peer_watch overlay_all )
[ "$FLAVOR" = staging ] && extra=( moon moon_beacons moon_raid moon_raid_loot moon_loot moon_day moon_events moon_infiltrate raid_netops
        moon_hellmouth_jump vendor_prices wall wall_staging cave_event moon_share drop_rejoin st8_stranger_guard raid_first strike_levels
        nightfall_loot default_shader chat chat_commands peer_watch overlay_all )
for l in "${extra[@]}"; do
    [ -f "$L/$l.txt" ] && layers+=( --layer "$L/$l.txt" ) || echo "compose_prod: layer $l.txt missing (skipped)" >&2
done
rm -rf "$OUT/composed"; mkdir -p "$OUT/composed"
XDR_FAKE_PAD=1 XDR_PAD_LIVE="$OUT/pad_live.txt" XDR_COMPOSED_DIR="$OUT/composed" "$XD/tools/play_x360.sh" --activity patrol --dry-run \
    --accounts agent --display virtual --pads script --audio none --crucible on --earth on --bounties on --frontier on --venus-levels off \
    "${layers[@]}" >/dev/null
f=$(ls "$OUT"/composed/*.txt | head -1)
{ cat "$f"; echo; echo "# ---- compose_prod.sh: the world's account file"
  echo 'bap-gateway.ws_state_file="/rpcs3/destiny_re/server/state/accounts_replay.json"'; } > "$OUT/settings_$FLAVOR.txt"
sed -i -e 's|_agent\.json|_replay.json|g' -e 's|state/fairplay_agent|state/fairplay_replay|g' "$OUT/settings_$FLAVOR.txt"
echo "$OUT/settings_$FLAVOR.txt"
