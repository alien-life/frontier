# server/tower: the Tower's data (P2 TOWER, frontier build 2026-10-10)

What the layer `server/layers/tower.txt` turns on, and what each file here is. Notes and evidence: `research/impl/p2/NOTES_P2.md`.

| file | what | written by |
|---|---|---|
| `quests.json` | the six exotic quests of the disc as a quest book: starts (the Vanguard Mentor Missive's offers at Xander), steps (counter or carrier), hand-ins (vendor, offer), the rule that counts each counter | `tools/tower_make_data.py` (derived from the shells and the vendors' offers; objectives by hand in that file) |
| `custom_bounties.json` | the `ws_bounty_custom_file` of `bounties.py`: kinds, links, objectives (the quest counters, the custom bounties, 17 other shells) and the custom rewards | `tools/tower_make_data.py` |
| `tower_text_pack.json` | an `xdr-text/1` pack (P4's format): honest names and descriptions for the custom bounties and the quest steps whose counters differ from the disc text. Not composed; copy it to `content/text/tower.json` to build it (`tools/xtext.py build tower`) | `tools/tower_make_data.py` |
| `tower_text_wishes.json` | the same wishes as plain data, with the disc text each replaces | `tools/tower_make_data.py` |
| `board_seeds.json` | 24 weekly vendor seeds that put one frontier, one public-event and one Crucible custom bounty on Xander's board each week | `tools/tower_make_board.py` |
| `../sandbox_tower_x360.json` | the session's Tower section plus the six actor rows that bring Xander, Xur and Saladin | `tools/tower_make_sandbox.py` |

Every generated file has a drift test (`server/tests/test_tower_*.py` run the generators with `--check`): change the generator, run it, never edit the output.

## What the player sees

- **Xander 99-40** stands at the bounty board (-5.3, 18.5), **Xur** (Agent of the Nine) at two points and **Lord Saladin** (Iron Banner) at (21.5, 74.9). The bag shows a progress bar under
  every bounty that is a counter and the tooltip a line "n OF m COMPLETED".
- **Exotic quests.** At level 20 (setting `xdr_tower_quest_min_level`) the server gives the class's **Vanguard Mentor Missive** when no quest runs. Hand it in at Xander: the client's dialog lists
  four quests (the missive's four offers); the one chosen starts. Steps are counters (kills, wins, medals, public events, area bosses, purchases) or items to hand in (Xander, Ikora, the Gunsmith).
  The last hand-in gives the exotic. Quests that need the Speaker (Thorn, Pocket Infinity) are refused until Tower North is in the Tower (`xdr_tower_quest_vendors`).
- **Custom bounties** (reward replaced by ours at the turn-in; the tile still shows the disc's reward until the text overlay): 649 / 688 Venus (frontier), 659 public events, 584 Crucible, 672 weekly boss,
  2533 the contested zone (handed out when the zone controller emits `zone_enter`, `xdr_tower_contracts`).
- **The weekly board** (setting `xdr_tower_vendor_seed="weekly"`, on in the layer): Tuesday 09:00 UTC every vendor's stock turns over together; Xander's board features this week's custom bounties.

## Admin (the sandbox CLI, `xctl.sh sandbox bounty ...`)

```
bounty quest list                       the six quests: state, step, the item to look for, startable, the vendors they need, reputation recorded
bounty quest start <quest>              give the first step of a quest at once (a name or its start: fate, bad, inv, super, thorn, pocket)
bounty quest missive [class]            give the class's Mentor Missive now
bounty quest reset <quest> | done <quest>
bounty emit <event> [json]              one C2 event for this character ({"repeat": 20} sends it 20 times); the counters move at once
bounty event <json>                     as before (kinds pve_kill, pvp_kill, pvp_match, activity_complete and now every kind a custom objective names)
bounty give <index> | progress <index> <n> | complete <index> | abandon <index> | list
```

## Settings (all `bap-gateway.`)

| key | default | what |
|---|---|---|
| `ws_bounty_custom_file` | (layer) `server/tower/custom_bounties.json` | objectives, links, rewards (bounties.py) |
| `xdr_tower_quest_vendors` | `[8, 12, 26]` | the hand-in vendors that are in the Tower; a quest that needs another is refused |
| `xdr_tower_quest_min_level` | 20 | the character level the missive comes at |
| `xdr_tower_quest_missive` | `auto` | `off` = no automatic missive (the admin command still gives one) |
| `xdr_tower_quest_wait_s` | 3600 | seconds between two missives |
| `xdr_tower_contracts` | (layer) `{"zone_enter": [2533]}` | an event hands bounty shells out at the character's next tick |
| `xdr_tower_contract_wait_s` | 1800 | seconds before a contract comes again |
| `xdr_tower_vendor_seed` | (layer) `weekly` | `weekly` = the character object carries the week's vendor seed; `off` = the vendors' own rotations |
| `xdr_tower_tick_s` | 5 | seconds between two ticks of one character |

## Events

Consumed from the C2 bus (bridged to the bounty counters as kind = the event name; `pvp_kill` only inside a zone, as `zone_pvp_kill`): `public_event`, `boss_kill`, `zone_enter`, `zone_exit`, `zone_extract`,
`area_flip`, `cave_window`, `crucible_match_end`, `crucible_medal`. Emitted: `quest_step` (character_id, quest, step, done), `vendor_buy` (character_id, vendor, offer, item), `dismantle` (character_id,
item_kind, tier, index). The host's own kill events get the scenario and the character's zone (so a bounty can say "on Venus").
