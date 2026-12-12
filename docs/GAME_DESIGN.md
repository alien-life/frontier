# Game design: the private server's identity and gameplay loop

Version 1, 2026-10-10 (orchestrator). v0 set the identity from the user's direction; v1 answers its open questions with
the research of `research/frontier/PLAN_FRONTIER.md` (seven work packages FR1-FR7, 24 live agent sessions, evidence in
`research/frontier/fr<n>/NOTES_FR<n>.md`, merged into FINDINGS X528-X547; two orchestrator follow-up runs on enemy level and player damage) and adds the implementation plan (section 10).
Tags as in `FINDINGS.md`: VERIFIED = a run, file or the client's code shows it, INFERRED = concluded. Numbers marked
PROPOSAL are our choice, not game data. Decisions still open for the user are in section 11b, each with a default.

## 1. Identity

> **The online Destiny 1 that never was.** Level up in the Cosmodrome, then go to Venus: a shared frontier where the
> server runs a living war, the best gear comes from the most dangerous ground, and you take it into the Crucible.
> The Vault of Glass waits at the end.

- **Why not a faithful 2014 recreation:** the story missions do not transfer seamlessly (they end on safety-net timers,
  objects that need "use" show no prompt, the post-game screen does not let go; X521-X524). The user's decision
  (2026-10-10): embrace that the game changes, and add our own rules and content.
- **What it keeps:** the feel of Destiny 1: gunplay, classes, the Tower, the Cosmodrome, Venus, the Crucible, the Vault
  of Glass, Rahool and engrams, bounties, exotics and their quests.
- **What it adds:** a world that remembers and reacts (we run the activity host), a contested PvPvE zone with
  extraction, a loot chase on our own tables, our own bounties and quests, our own story.
- **Fiction:** fan fiction inside the Destiny brand, "something that could have been but never was" (section 8).
- **Who it is for:** the user and friends first (one fireteam, 6-8 people), a public release later.
- **Working title:** not chosen (the user's call).

## 2. Pillars

1. **Destiny's flavour, our rules.** It must feel like Destiny 1 in the hand. The rules around it are ours.
2. **The server is the game master.** The world has state that outlives a session; the server tells the players what is
   happening.
3. **Gear from the world, proven in the Crucible.** The best rolls come from the hardest places and matter in PvP
   through their stats, perks and exotics (level and Light do not change PvP damage on this build, section 6.5).
4. **A world for a fireteam of friends.** One fireteam of up to 6 (8 with two client pokes) shares a world.
5. **A story that could have been.** Told with the disc's own voice lines and text now, our own text after the overlay.

## 3. The player journey

| Stage | Level | Where | What the player does | What they get |
|---|---|---|---|---|
| Onboarding | 1-20 in about 4 hours | The Cosmodrome: patrol, eight mission areas as free roam, the Walker, the loot cave window | Learn the guns and the world; public events, area bosses, Walkers, the cave | Levels, a first kit, each area boss's own legendary |
| Hub | any | The Tower: Xander at the bounty board, Xur, Saladin, Rahool, the mentors, the Gunsmith | Bounties with progress bars, six exotic quests, decrypts, vendors | Experience, quest steps, exotics, gear |
| The frontier | Light 20-28 | Venus (Ishtar Sink), persistent: six public areas plus 17 mission areas | World events, the Fallen-Vex war for each area, area control | Light-bearing armour (item level 21-25), rolled armour, reputation |
| The contested zone | Light 24-29 | Ember Caves on Venus, PvP on, extraction | Fight the PvE and each other; carry loot out | The best drop tables, item level up to 29, extraction rolls |
| Crucible | any | Clash, Rumble, Skirmish (Control later) | PvP with world gear (gear-on) or with even stats (normalised) | Marks, Crucible reputation, gear |
| Final frontier | Light 28-30 | The Vault of Glass (6 players), gate in Waking Ruins | The raid | Item level 28-30, the top of Light |

**Loops by time scale:**

- **Session (60-90 min):** drop in; the HUD says what the war is doing (an area flipped, an incursion coming); events,
  bounties, engrams; then the Crucible or the zone.
- **Week:** the reset moves the frontier (guardian control halves), the server pins every vendor's clock so stock turns
  over together (FR6-I7), Xur's stock changes, Iron Banner runs as a weekly Crucible event (label and rewards, section
  6.5). A raid night.
- **Arc (a season, 6 weeks PROPOSAL):** a Venus story arc (section 8) with a war meter that ends in a set piece and the
  Vault; the frontier's war state resets.

## 4. Progression

- **Levels 1-20: about 4 hours** (PROPOSAL, one parameter; FR2-Q4). Curve 400 + 250 (n - 1) per level, 50,350 XP in all
  (1.00: 305,900); XP by kill rank 14 / 22 / 110 / 450 (fodder, standard, major, ultra), public event 900, patrol
  mission 300, area boss 1,500, bounties at 0.165 of their 1.00 value. Modelled pace: level 5 at 15 min, 10 at 63, 15 at
  141, 20 at 250 (`design/economy/ECONOMY.md` 3; the kill rates come from the user's own five sessions). No XP past 20:
  reputation instead.
- **Abilities and upgrades are earned** (2026-10-16, decision 11a; research/npe/PLAN_PROGRESSION.md, `server/layers/progression.txt`). The worn
  subclass earns the character's XP on the 1.00 curve (its first 20 steps are the subclass progressions' own): grenade at level 2, jump 3, Super 4
  (the 2015 live server did the same, destiny_re F508), switched on by the server; the second subclass at 15; past 20 a kill feeds the worn subclass
  by rank. Gear: a new piece keeps only the nodes its grid level reaches, kills give worn gear 500 / 800 / 3,000 / 10,000 XP by rank in every stage,
  the client opens the tree column by column, and each pick costs a dismantle material (Weapon Parts / the class's armour material; Ascendant
  Energy / Shard for a Legendary's last node). This replaces the sandbox's maxing on equip (and ECONOMY.md D13's "materials keep no sink").
- **Light 20-30 is a server lever** (VERIFIED, FR2-Q5: the client's code in Unicorn and live, LIGHT 84 -> plate 26).
  Effective level = floor(max(level, curve(Light))): Light 20 -> 21, then +11 per level, 120 -> 30. Only worn helmet,
  gauntlets, chest and legs of Rare, Legendary or Exotic tier carry Light. The server sets each piece's item level
  (object +0x20 up to 25, +0x18 above); a set at item level L gives level L.
- **Light bands by source** (PROPOSAL, built): Cosmodrome boss drops carry the area's own item level (hangar 2-5, the Hive
  dome 3-6, dome C 4-7, the Last Array 5-8, Crota 10, the Refinery and Rasputin 18, the command level 20; the patrol bosses
  and Walkers 4-6: `server/scenarios_roam/fr2_cosmo_ilvl.json`, L2-3), everything else of the Cosmodrome the character's
  level; Venus patrol Rare 21-23 / Legendary 22-25 (cap 24); contested zone 22-24 / 24-29 (cap 28-29); Crucible 21-23 /
  22-26; the Vault: chests legendary 27-28 (rare 26-27), the Oracle / Templar drops 28-29, Atheon 29-30, exotic 30
  (`server/vault/economy_vault.json`, V1-3; only the Vault reaches 30).
- **Why Light matters: enemy level** (VERIFIED, FR5-Q2 / FR2-Q7, and the client's own factor read in the live Venus world,
  L1-5): a player's hit on an enemy at or below the player's effective level counts 1.0; at +1 / +2 / +3 it counts
  **0.68 / 0.55 / 0.48**, and **from +4 up nothing**; an enemy 2 above hits the player x2.0, 6 or more above x5.0. The
  player's effective level (with Light) is what counts. Live: a player of effective level 24 took 9.66 hp off a level-22
  Harpy in one burst and 6.08 / 2.03 off level-26 units (L1-10; the size of the reduction in live damage is inferred from
  the function, hit counts are unknown). So every place sets its enemies within 3 levels of the players it is for, and
  the Venus bands are a gear gate: the Cliffs and the Commons (20-23) at Light 20-22, the mission areas (23-26) at 24-26,
  the Citadel (25-28) at 27+, Ember Caves (26-29) at 28+, the Juncture (30) at Light 30 (L1-12, PROPOSAL).
- **Enemy level is content, and the content overlay is the lever** (VERIFIED, X552 for the source, X558 for the lever).
  A Venus unit's level comes from a per-squad-cell level table (tag 0x80FF5507 in package 0x3FA), not from the row. The
  changed table delivered as a sparse content overlay built from the owner's disc (`tools/venus_level_prepare.py
  prepare`, 98 kB, no disc bytes in the repo; staged with the signature patch like a text pack, and merged with one into
  the single overlay directory Xenia takes) raises every Venus squad to the 20-30 map below; the raid's own keys (27-30)
  and Earth (2-8) are untouched; nine sessions, no crash. Squads without a cell key (the Citadel's Vex-block event squads,
  some dropship pilots, all 15 squads of Waking Ruins) read 0 or the disc's 12: harmless for damage (a weaker enemy takes
  1.0), but the Spire's Vex stay at 12 until a cell-less default exists (open, V1-14). The map (`tools/venus_level_map.py`,
  the disc's order kept inside an area):

  | Area | Bubble | Levels |
  |---|---|---|
  | Ishtar Cliffs (the landing) | 10 | 20-22 |
  | Ishtar Commons | 15 | 21-23 |
  | The Shattered Coast | 20 | 23 |
  | The mission areas (one ladder) | 0, 5, 6, 7, 8, 13, 21, 23 | 23-26 |
  | The Citadel (the bridge guardians at 28) | 4 | 25-28 |
  | Ember Caves (the contested zone) | 9 | 26-29 |
  | The Juncture | 12 | 30 |

  In the user's session: `play_x360.sh --venus-levels auto` (on with the frontier; off = Venus at 10-14 as before).

## 5. Loot and the economy

Numbers, tables and the switch are in `design/economy/` (ECONOMY.md, generated from
`research/frontier/fr2/economy_params.py`); the server code is the FR2 overlay (`server/handlers/fr2_economy_x360.py`,
off unless `bap-gateway.xdr_fr2_overlay` is set, 28/28 tests, live in two agent sessions).

- **Today's defects** (VERIFIED, FR2-Q1, the user's own session 20261010T192712Z): every kill rolls one generic table
  (70 % nothing, 29 % green, 1 % blue, never purple); a green or blue engram decrypts into a legendary or exotic about 97 %
  of the time (decrypts draw from the 132-item test arsenal, which has no green or blue gear); a full bucket refuses
  every drop. The overlay fixes all three: tables per place and enemy rank, decrypt by tier from pools of the whole disc
  (525 weapons, 1,233 armour pieces), overflow to the vault.
- **Rarities and Rahool** (PROPOSAL, profile "frontier"): green engram -> 85 % uncommon / 15 % rare; blue -> 8 / 80 / 12
  uncommon / rare / legendary; purple -> 5 / 90 / 5 rare / legendary / exotic; exotic -> exotic. Engrams remember where
  they dropped and decrypt at that place's item level.
- **Drop tables by place and rank** (PROPOSAL, ECONOMY.md 4): e.g. a major enemy drops green / blue / purple / exotic at
  25 / 15 / 1.5 / 0.1 % in the Cosmodrome, 10 / 12 / 2.5 / 0.2 % on Venus, 5 / 14 / 5 / 0.4 % in the contested zone.
  Modelled hour of Cosmodrome play: 10.9 green, 5.1 blue, 0.7 purple engrams, 2,100 Glimmer.
- **Rolls:**
  - Armour: the server picks each piece's Intellect / Discipline / Strength roll (node state) and its strength inside
    the range (seed bytes); the client shows exactly the server's numbers (VERIFIED, Unicorn 6/6). Better places roll
    better (overlay feature `rolls`).
  - Weapons: the 1.00 grids have no random perk columns; the random nodes crash the client when misused (F620,
    reproduced 12/12). Variety comes from giving a weapon one of the 9-16 grid rows of its type (the client's grid check
    accepts it in Unicorn, not yet seen live: FR2-I7) and from curated lists per source.
- **Curated drops:** each Cosmodrome area boss drops its own legendary (VERIFIED live: the Dark Within Knight's own table
  dropped Vanquisher VIII three times; the pickup is not yet shown, FR7-I3); exotics come from the six disc exotic
  quests, Xur's weekly stock and the rarest tables.
- **The loot cave** returns as a timed window at Skywatch (bubble 0): 9 Hive squads, respawn 8 s after a kill (VERIFIED
  live, 9 of 9 re-placements at 7.8-8.0 s), a hot table inside the window. PROPOSAL: one window an hour, 10 minutes,
  engram odds x1.25, Glimmer x1.5, at most 12 engrams per player per window (about half an hour of patrol engrams). The
  window code exists (`fr7_cave_x360.py`, off by default); the real cave mouth near (-700, -385) is still to be found.
- **Currencies and reputation:** Glimmer, Vanguard Marks (item 900) and Crucible Marks (901) as server-granted stacks (two
  catalog lines missing today, FR5-Q6); Strange Coins for Xur; reputation on the client's repeating progression rows
  (Crucible 120; Venus and the zone on 121 / 122, INFERRED faction rows; FR2-Q3, FR5-Q6). Names stay the disc's until
  the text overlay.
- **Vendors** (FR6-Q5): the server decides which vendors stand in the Tower and answers every purchase; it does not
  change their stock tables or prices, but can pin their clocks for the weekly reset (INFERRED, FR6-I7).

## 6. Places

### 6.1 The Cosmodrome: onboarding (levels 1-20)

- **Patrol (row 40) stays the hub.** Its bubbles 17 and 21 have no content (a transfer there is a black screen,
  VERIFIED); bubble 10 is the Jovian Complex and renders with no units (PT4, X623, correcting the earlier black-screen note): keep players out of them.
- **Eight mission areas as free roam, all live** (FR7, P3, L2; VERIFIED, X559); since PT1 the hangar is tutorial-only and since PT4 (2026-10-15, the user:
  "remove this mission entirely") the Hive dome / Lunar Complex is out, so six play areas remain: the hangar (row 129, tutorial), ~~the Hive dome (135)~~,
  dome C (140), the Last Array (145), Crota's hillside (346), the Refinery (329), Rasputin's bunker (331), the command
  level (427). A mission's scenario runs with an empty script and its own population. The four expansion areas use the
  nodes' NORMAL rows: the hard rows P3 had wired (348 / 330 / 332 / 428) carry level tests of 26 / 20 / 20 / 22 and the
  client refuses them with reason 23 (`activity_failed_to_load_missing_permissions`), so a free-roam row's level is also
  the portal's level. Moving between areas is a load of 30-70 s.
- **Walked portals** (L2-8): a gateway is the nearest patrol bubble to the area's real place; a player who STAYS 12 s in
  it at the row's level is sent in (a crossing does nothing, a lower level does nothing); the way back is the arrival
  bubble again (6 s). Shared gateways form a ladder on the character's own boss-kill record: Dock 13 (bubble 13) = the
  hangar (level 5); the Hive dome's bubble 8 (6); the ruins by dome C, bubble 9 = dome C (7), then the Last Array (8), then
  Crota's hillside (10); the Refinery area, bubble 19 = the Refinery (18), then Rasputin's bunker (18), then the command
  level (20). Rasputin's gateway is the weakest (188 m from the bunker); interactable-object portals are the next step.
- **Route by the areas' own level** (the disc rows name it; the enemies come from each mission's content, which is
  authored at that level, X546): A Guardian Rises (1) as the opening; patrol and the Divide (4); the dome (6), dome C (7),
  the Last Array (8), the Lair (8), Crota's hillside (10); the Refinery and Rasputin's bunker (18); the command level (20).
  The story missions stay on their nodes as optional stories (they end on safety nets); free-roam areas have their own
  rows (decision 11b-9). While the layer is composed, chain 346 is the free-roam Crota (M5's scripted strike stays on 348).
- **Walkers in patrol** (VERIFIED live): the Divide (bubble 12) and the Blast (bubble 2) carry the Walker's data; `spawn
  12 walker` puts a Devil Walker into plain patrol with its event tracker. Each Walker has its own table and legendary
  (Tomorrow's Answer, Final Rest II); a real kill with the player's gun is still not shown (FR7-I6: actor units cannot be
  admin-killed).
- **Area bosses, twelve tables with their own legendary** (VERIFIED, L2-3 offline over all twelve; live first-kill drops
  at eight bosses, and one legendary, Crusader I, PICKED UP BY TOUCH, X559): the eight area bosses, the lookout captain
  (bubble 4), the Skywatch ogre (bubble 0) and the two Walkers. Rule (decision 11b-10): the boss's own named legendary is
  **guaranteed on a character's first kill of that boss, then 25 %** (the per-character record `boss_first` lives with the
  character); plus the engram chances of an area boss (blue 100 %, purple 25 %, exotic 1 %); plus one curated roll (three
  legendary weapons of the boss's own set at 6 % each, one armour piece of the set FOR THE KILLER'S CLASS at 4 % per
  piece, nothing 66 %); everything at the area's item level. Every drop can be worn by a character at the area's level
  (the server sends no level requirement: 92 of 92 drops in the client's own equip code, 92 worn live). A full weapon
  bucket makes the client send no pickup: the drop goes to the vault after 60 s (`give ... replace` frees nothing). With
  the FR2 economy on, a boss squad's own table is rolled only because the Cosmodrome handler strips the per-kind table
  from its kills (`own_tables`, L2-4). The Last Array's boss is the control entrance's guards (its Knight was a dropship
  delivery that never comes under an empty script).
- **The loot cave** (section 5) from level 6: one 10-minute window an hour on the wall clock; live, 7 kills gave 7
  hot-table rolls and 7 re-placements at 8.0 s (L2-12); the window's close and the per-player cap are offline-tested.
- **After the playtest of 2026-10-12** (PT1, X568-X575, `research/playtest/TEST_PT1.md`): the hangar (Restoration, the warp drive) is out of free roam
  and kept for the tutorial (seven areas; the Restoration node on the map cannot be hidden by a server setting); **golden chests** pay 1-3 Strange Coins,
  once per chest per character per week; **day and night** run on a 40-minute wall-clock cycle (night 8 min, still readable); **the Grottos** (patrol
  bubble 15) and the patrol's other unfilled bubbles are populated; the areas get the doors their story scripts open and the Refinery's Hive their
  mission objective (the stuck Hive by the Refinery's door is NOT solved, X572); **instance lines** in the patrol HUD with our own words ("ENTERING:
  <AREA> - STAY TO ENTER", "LEFT INSTANCE - THE COSMODROME"), drawn by the game 10-30 s late (X574).
- **After the playtest of 2026-10-13** (PT2, X582-X591, `research/playtest/TEST_PT2.md`): the instance notices are **drawn by Xenia** from the
  server's notice hub (ENTERING <AREA> with the gateway's 12 s countdown, ENTRY CANCELLED, INSTANCE: <AREA>, LEAVING <AREA>, THE COSMODROME; the PT1 HUD
  lines step back while the client is connected); **the way back returns the player to where they entered the gateway** (exact with `--pine xenia`;
  the gateway re-arms only after the player left it and 30 s passed); activity 135's area is named **THE LUNAR COMPLEX** (its banner); **the Breach**
  (bubble 3) gets its light control switched on in free roam (dim, not full: full light needs the first mission's Ghost light-up); **the instance
  areas** get the open world's squads in the bubbles their mission does not populate (the Grottos 11, respawn 90 s).
- **In your session:** `play_x360.sh --cosmodrome auto` (on with the frontier; it turns the chain pokes on, which the
  Earth missions' live tests always ran with; since PT1 it also composes `cosmo_objects.txt` and `instance.txt` and stages the `instance` text pack;
  since PT2 also `cosmo_light.txt` and `XDR_NOTICE`).

### 6.2 Venus: the frontier (Light 20-28, persistent)

- **It launches today** (VERIFIED, FR3-Q1): `venus_patrols_1` from a directory built offline from the disc
  (`server/scenarios_dest/`), chained from the Earth patrol in 17 s, with character flag 68 and three overlay settings;
  every one of 23 areas reached by transfer; 28-30 fps on an agent lane (FR3-Q7). The director route from the Tower's map
  is the next step (FR3-I2).
- **The map** (FR3-Q2): six public areas with the game's names (Ishtar Cliffs, Ishtar Commons, The Shattered Coast, Ember
  Caves, The Citadel, Waking Ruins) and 17 mission areas (The Nexus, The Archive, Ishtar Academy, Winter's Run, Endless
  Steps ...), one coordinate system. The Vault of Glass gate stands in Waking Ruins (the portal arch, 588 m east of the
  Cliffs' spawn); the raid starts in the same bubble.
- **A real war needs no scripting:** Fallen and Vex attack each other on their own (VERIFIED with controls); they share
  the Cliffs, the Commons, Ishtar Academy and bubble 21. The disc's seven Venus public events are ready material (Vex
  blocks with Hydra-class 9,000-hp units, Destroy Fallen Walker, a dropship, a pike gang, the Commons skirmish).
- **World state** (built, FR3-Q5: `server/handlers/fr3_world.py` + `fr3_world_x360.py`, off by default, 33 tests, the
  hook live): per area a control meter per side; player kills move it (minor 1 / major 3 / elite 10); an area flips at 20
  and is retaken at 50; enemy pressure rises 1 point per 5 minutes of play (a quarter of that while nobody plays, up to
  24 h); the weekly reset halves the guardians' control; who holds an area decides its population. Shown at the next
  launch (arrival population, VERIFIED: one kill shrank the next arrival from 3 squad rows to 1); a live re-compile and
  a live flip are still to do (FR3-I7).
- **What players see:** the area title cards, any of 62 disc HUD lines and the event banners by server row (VERIFIED,
  photographed); words are the disc's until the text overlay (decision 11b-14).
- **Enemy level** (section 4): 20-30 by area through the level overlay (L1, X558): the Cliffs 20-22, the Commons 21-23,
  the Coast 23, the mission areas 23-26, the Citadel 25-28, Ember Caves 26-29, the Juncture 30. Public event squads with
  a cell key follow the table (the Cliffs' dropship pilots 20, the Citadel's guardian cloud 28); those without one read 0.
- **The Vault gate** (P5, V1): a fireteam of six at effective level 26 standing in Waking Ruins' raid-start volume
  (726E51DE/28/57) is sent into the Vault after 5 s (row 201 served as `venus_raid_1`; the level guard is the spine
  handler's, `gate_min_level`); `--vault solo` lets one guardian of any level through for a look. Live: the director route
  to Venus (62 s), the transfer to the Ruins, the gate beat, the chain and the raid world with the team Spire, 0 errors
  (V1-16).
- **Landing:** Ishtar Cliffs (the patrol's start) by default (decision 11b-13); a fixed start zone is one setting.

### 6.3 The contested zone (Ember Caves, PvP on, extraction)

- **Site** (FR3-Q6): Ember Caves (bubble 9): a 250 x 275 m desert basin with one named entrance and a ramp, 14 Fallen cells,
  the tank drop, dropship and pike-gang events, the farthest area from the Cliffs. The Citadel's bridge is the second site
  for a later arc. Waking Ruins stays neutral.
- **Hostile players: yes** (VERIFIED, FR4-Q3): with factions 16 / 17 sent by the server on a patrol row, each console sees
  the other player as hostile (red radar dot, the client's relation function).
- **Damage between players in a patrol: not yet decided.** One valid negative (12 aimed bursts at 2.8 m, no hit); the
  follow-up `fr4h` was void because the scripted aim fired at a bush and, in its Crucible control, at a wall (X547). The
  test needs a reticle-on-target check or a person at the pad: ten minutes of the user's time with two consoles would
  settle it (S3's first item). If the client will not let players hurt each other outside a Crucible map, the zone
  needs a client lever (a Xenia world-entry poke applier, about 3 days, FR4-I2) or a fallback (decision 11b-6).
- **Extraction rules** (server tier, VERIFIED with the real item code, FR4-Q5): loot granted while a player is in the zone
  is **carried** (a ledger of instance ids; engrams in practice, worn items are never taken); a **player kill** moves the
  carried items to the killer (the kill report names killer, victim and the victim's position, VERIFIED); an AI kill or
  a disconnect destroys them; **extraction** = walking into one of the zone's player-monitor volumes at the entrance or
  the ramp, leaving the bubble, or orbit, which clears the ledger and rolls an extraction reward (PROPOSAL: 60 % purple
  engram, 5 % exotic). The server sees no positions other than these volumes and kill reports, and cannot drop items on
  the ground except through kills: supply drops are placed squads with their own tables.
- **Fair play** applies (section 6.5); consoles above about 80 ms round trip are warned or kept out (PROPOSAL).

### 6.4 The Tower: the hub

- **Xander 99-40 is back at the bounty board** (VERIFIED live, FR6-Q1): our host never spawned six actor slots of Tower
  bubble 3; sending them brings Xander (his own BOUNTY TRACKER screen), Xur (Agent of the Nine) and Lord Saladin (Iron
  Banner). Zavala gets his own screen back; the stand-in watcher becomes a fallback.
- **Bounty progress is visible** (VERIFIED live, FR6-Q3; H277 fixed): the bag tiles show progress bars once the server's
  bounty object carries the item's own talent-grid row (setting `ws_bounty_grids_file`, off by default). 126 disc bounty
  items have the needed one-step grid (Vanguard 42, Crucible 28, Exotic 24, Reef 18, Iron Banner 12, other 2).
- **Custom bounties** = a disc bounty whose text fits, with our counter, our events and our reward (the disc's shown
  reward differs from the granted one until the overlay). Contested-zone jobs ("extract three times") are custom
  bounties.
- **Exotic quests:** the disc holds six complete ones: Fate of All Fools, Bad Juju, Invective, Thorn, Pocket Infinity,
  Super Good Advice (start items, steps, hand-ins at Xander, Ikora, the Gunsmith and the Speaker, the exotic as the last
  offer). Two run end to end through our server code (19/19); the client has a native hand-in dialog (seen live). Quest
  steps share the five bounty slots; the Speaker's quests need Tower North, which does not load yet (FR6-I8).
- **Vendor roles:** Rahool decrypts (section 5); the class mentors sell armour for Vanguard Marks; Saladin is the gear-on
  playlists' face; Xur is the weekly exotic stock (Strange Coins); the faction vendors (Tower North) wait for FR6-I8.

### 6.5 The Crucible

- **Today** (VERIFIED, FR5-Q1): Clash and Rumble play end to end (clock, win banner, three post-game pages, the client
  relaunches the playlist by itself, so friends stay together). The server can place Control zones, heavy and special
  ammo and relics on a map (drawn by the client), but it sees no player positions, so zone occupancy and relic carrying
  need one experiment (FR5-I5 step 1) before Control and Salvage can be promised.
- **Level and Light do not change PvP damage on this disc** (VERIFIED, FR5-Q2: the client's player-to-player level
  curves are flat; Iron Banner's row only changes two variables and the card text). So:
  - **normalised playlists** = the server sends every player the same stat totals for the match (PROPOSAL, FR5-I7);
  - **gear-on playlists** = the real totals: armour stats, perks and exotics matter;
  - **Iron Banner** = a weekly event with Saladin's vendor and doubled rewards, not a level mechanism.
- **For 6-8 friends:** Clash 3v3 / 4v4, Rumble up to 6, Skirmish 3v3. No bot filling (a bot is a whole console; ghosts are
  invisible). Teams balanced by rating (`fr5_mm_x360.py`, 11 tests; wiring needs the team known before spawn, FR5-I3).
- **Feel over the internet** (VERIFIED, FR5-Q3): with 0 / 40 / 80 / 160 ms between two consoles a Clash keeps 29.6-29.9
  fps and never fails; each console reports its own round trip and jitter, so the server can pick the best-connected
  console as physics host (FR5-I8). How hits feel at 80 ms is the players' call.
- **Fair play** (VERIFIED in tests, FR5-Q5): the only PvP event the server hears is the victim's kill report. Rules R1-R11
  (sender is victim or killer, factions match teams, no double deaths, kill rate, teleport distances, link figures ...)
  in `fr5_fairplay_x360.py`, log mode first. Not detectable: aimbots, wall hacks, health or ammo edits, a physics host
  that fabricates hits.
- **Rewards:** match-end loot tables per result (built, off by default), marks, Crucible reputation (progression 120);
  whether the post-game pages show a server grant is not yet seen (FR5-I1).

### 6.6 The Vault of Glass: the final frontier (Light 26-30, six players; built 2026-10-12, V1-V3)

The raid scenario `venus_raid_1` as ONE generated sandbox section (`tools/vog360/make_vault_sandbox.py` merges the
packages' fragments `server/vault/frag_*.json` into `server/vault/sandbox_vault.json`; team rules by default, the solo /
accelerated overlay `sandbox_vault_solo.json`), composed by `play_x360.sh --vault auto` for `--activity raid` and, with
the frontier, behind the Waking Ruins gate. Facts are VERIFIED in the runs of `research/loop/v1..v3/NOTES_V*.md` unless
marked; X560-X562.

- **The route** (V1-6, V3-2): bubble 28 Waking Ruins (the Spire) -> **bubble 2, the entrance cave** ("THE TRIAL OF KABR",
  chest 1) -> a walk into **bubble 16, the Templar's Well** (38 s, the client changes bubble by itself) -> **bubble 17,
  the Gorgons' Labyrinth** (the ledge A3BE311F, the maze, the exit at the west end) -> **bubble 18, the whole second half**:
  the jumping puzzle (zone E2207C3B down to D40694CE), the Glass Throne (3D67A168) and the two mirrored time-portal pockets
  1,000 m to either side (west x -840, east x 1150): the time portals are zone transfers inside bubble 18, not bubbles.
- **The Spire (encounter `spire`, team rules; V1-2, V1-13, V1-15, V1-17):** a leader + actor Praetorian (kind 809E0E6A) is
  placed 90 s after a plate goes active and walks onto it (1.9-3.5 m from the centre live); alive 60 s later it CAPTURES
  the plate (progress -20 %, the Spire object steps down: "the Vex are taking control"); a killed Praetorian cancels the
  capture; the Spire forms in 240 s with all three plates held (the rate is seconds x active / 3, so two held plates also
  finish); escorts guard each plate (`escorts.per_pillar`, the one engine edit). Completion sends the gate devices
  (726E51DE/4/0 + /4/2) and 15 s later (6 s solo) orders the party into the cave; the checkpoint `vault` is recorded. Live
  on the real plates with a pad walk to C and the monitors for A / B: placements, captures, the reversal, the completion,
  the transfer, the restore of a checkpoint by a relaunch. The door object is the circular Vex portal at (88, -367, 40);
  **its visible opening is not shown** (the devices change nothing the eye sees, as on PS3 H93). The three Spire messages
  are not in the disc's strings. The Ruins' Vex read 12 (no cell key).
- **Chest 1** `2E7A352E/4/0` at (85, -193, -10) in the cave, the only interactable there: an `interaction` incident
  (definition 1259; the object's NAME HASH at bit 99 of its payload, matched by the spine handler's `payload_hash`, or by
  order) pays `vault:chest_1` once per character per run. **No chest has been opened live yet** (three tries: not facing
  it, a fall, a ledge); the rule is proven on the host's own machinery (`test_vault_chest_flow.py`).
- **The Templar's Well (encounter `well`, V2):**
  - *Confluxes:* the client gives the host NO signal when a Vex reaches a Conflux (16 of 16 stood at their objective for
    150 s, nothing came), so the server decides: a Conflux squad not shot within its arrival time (about 30 s to the
    left / middle, 50 s to the right) is sacrificed and counted per Conflux; 4 at one Conflux (8 solo) is the wipe (the
    team back on the drop ledge, the phase re-armed); three stages with Fanatic legions (nameplate "27 Fanatic").
  - *Oracles:* an Oracle is a world OBJECT with 300 health at one of seven spots (ECA3F46F's first object of each pair;
    C2611D12's six in the Templar phase); its death is the object's own Sense +0x4 going 1 -> 0; the client marks the
    players "Marked for Negation x4" itself and clears it only on a transfer. Four waves (3 / 3 / 5 / 5) with a 15 s
    window (40 solo); a missed wave = the curse, then the Ritual wipe 6 s later; the last wave pays `vault:oracles`.
  - *The Templar:* the Relic (13DFFFBF/4/69) is picked up by X and consumed (its Sense, no incident); the Templar is the
    actor C2611D12/2/14 with a 25,000-health component outside the squad listing, its death the actor's Sense +0x30; a
    pillar of light marks one of five rings every 50 s (a cast of 12 s team / 30 solo): a Guardian standing in it blocks
    the teleport (ring 0 = monitor C2611D12/28/80 VERIFIED, 81-84 inferred) and three Minotaurs come; an unblocked
    teleport brings an Oracle wave; after 7 minutes the cycles quicken (the enrage). Death: `vault:templar` (live: Glimmer
    377 and raid weapon 2209), the Venus chest's object on, the checkpoint `templar`, 120 s later the transfer to the
    Gorgons' ledge (the order is logged; the arrival was not observed). The Venus chest `EF7F392E/4/1` (72, 97.5, on the
    Templar's ledge) sends incident ints [661, 860] on the 360, not 1259: its beat is the Well fragment's `well_venus_chest`
    (payout unproven). Not driven by the host: the Templar's shield, detainment, cleansing; the Ritual is the wipe.
- **The Gorgons' Labyrinth (encounter `labyrinth`, V3):** the Gaze with team rules: a Gorgon that notices a player starts
  a 10 s timer (20 solo); kill THAT squad or the team goes back to the ledge and the twelve Gorgons are placed again
  (live: three sightings answered in 2.3-4.6 s, two real wipes). Crossed on foot in 88 s from the landing (120.9, 391.5)
  to the west end (32, 517) over a map of the Gorgons' patrol tracks. The exit: a raid-bundle monitor whose `all` reports
  1 orders the team to the puzzle; /83 (which fired live) is the north half, **/85 is the unconfirmed candidate**
  (`xdr_vault_v3.labyrinth_exit_monitor`; the manual way on is `xctl sandbox transfer 18 E2207C3B`). Chests
  `DAFF45EA/4/1` (63.7, 276.8) and `/4/2` (204, 448): the two beats pay `vault:chest_gorgons_left` / `_right` by the order
  of the interactions; neither was reached (40 m short).
- **The jumping puzzle and the Gatekeeper:** 20 platform objects the host switches on, descending 85 m over 100 m; the
  pad walker falls, so the default is a transfer to the puzzle's lower end (`puzzle: skip`; `roam` for people). The
  Gatekeeper is PASSED, not built (its bundle 51804887 is mapped: 87 squads, four monitors, two Timegate volumes).
- **Atheon (encounter `atheon`, V3; live twice, X562):** the Throne monitor E9B6F45D/28/111 starts it; Atheon = leader
  squad E9B6F45D/1/8 + actor /2/9 (kind 80FE6DCD+E34), placed 3 s later on the far platform; waves every 40 s; 60 s in
  the timestream sends three random members (all, solo) to a pocket (the west one; the east point of zone 811C9DC5 is
  never picked by a transfer from the Throne); inside, the seven Oracle squads (kind 80FE725E) come one at a time with
  a 45 s window each; all dead = the members return and **Time's Vengeance opens as a rule**: a 45 s window in which
  Atheon's death counts (no buff mechanism is known; the host sees a death flag, not health); a death outside it is
  REWOUND (he returns at full health after 6 s); the enrage clock wipes the team. Death in the window: `vault:atheon`
  (two rolls; Vex Mythoclast at 2.5 % per roll), `ah_activity_complete`, the checkpoint ledger cleared, one `chain 0`
  order 12 s later takes the client out of the raid (live: it loaded activity 0, which the play layers map to the Tower).
  "Furthest three" cannot be chosen (the host has no player positions): random.
- **Checkpoints** (`handlers/vault_spine_x360.py`): `vault` (the Spire complete -> the cave), `well` (entering bubble 16),
  `oracles`, `templar` (-> the Gorgons' ledge), `labyrinth` (-> the puzzle), `throne` (Atheon up), `complete` (clears).
  Recorded per live character; a relaunch (`sandbox chain 121` or the director) restores the party leader's last one 8 s
  after the spawn. No weekly lock (decision 4c-9); hard mode (rows 122 / 123) is not built.
- **Loot (C10, `tools/vog360/vault_loot.py`):** eight tables from the 1.00 raid items only: the weapons 2202-2210, Vex
  Mythoclast 2067 (Atheon), the class sets (Prime Zealot 1026-1034 Hunter, Kabr 1188-1197 Titan, Hezen Lords 1350-1359
  Warlock; class-correct), Ascendant Shard / Energy 1653 / 1654, Spirit Bloom 1639, the Chatterwhite shader, the two
  ships, the sparrow; Glimmer on every table. Chests `vault:chest_1`, `_venus`, `_gorgons_left`, `_gorgons_right`; drop
  points `vault:oracles`, `vault:templar`, `vault:gatekeeper` (defined, unused), `vault:atheon`. Item levels by stage
  (section 4) through the econ layer's FR2 overlay; without it the tables drop unstamped.
- **Not yet:** a chest opened live (any of the four), the door's visible opening, the Spire's Vex at 27-30, the exit
  volume, the Gatekeeper, the puzzle on foot, the HUD texts of the encounters, hard mode, a six-player run (every live
  run used the solo overlay's limits; the team limits are configuration).

## 7. Multiplayer

- **The group is one fireteam** (VERIFIED, FR4-Q1/Q2): the client's fireteam maximum is the activity row's maximum clamped
  to 6 (patrol rows are 3), and a second fireteam cannot join a running 360 instance (no group sessions). So "6-8 in a
  world" = one fireteam: 6 with a row change, 8 with two client boot pokes (written, not yet run with 8 consoles; side
  effect: every row reports the same cap, the Tower's 16 becomes 8). Decision 11b-5.
- **Joining** is the invite path (VERIFIED: invite taken, in the host's patrol 24 s later); an invite broker can write a
  friend's invite file so nobody pastes a line (FR4-I6). The server holds 19 members, 8 verified offline.
- **Fallback for larger groups:** one instance per fireteam, sharing the server's world state (section 6.2): the war is
  common even when the room is not.
- **Remote play:** Tailscale for the peer ports plus one server (local or the AWS instance); the first two-site test is
  about four days of host-side and simulation work away (FR4-Q6, FR4-I9).

## 8. Story

- **Frame** (decision 11b-1): fan fiction inside the Destiny brand. Sourced background (FR1-Q7): Bungie's story was
  substantially revised from August 2013 (press on court documents, trust C); a datamined December 2013 build shows an
  earlier structure with Venus beats such as reaching the Archive and defeating a Vex gatekeeper for a key (forum
  datamine, secondhand). Three Venus arcs that end at the Vault, each built from disc lines (NOTES_FR1 section 4):
  - **A. The Gatekeeper's Price:** fragments and an Awoken broker;
  - **B. Praedyth's Timepiece:** Kabr, Pahanin and Praedyth's failed entry into the Vault;
  - **C. Osiris Sends You:** Osiris's invitations, the contested Academy, extraction by Awoken shuttle.
- **Delivery now:** the server picks disc strings by id: bounty texts, objective and event lines, item names as shells,
  and mission dialogue sequences with their subtitles, which the host can trigger (proven on PS3, used by the 360 M5
  flows). The Venus package carries about 750 unique lines including the Nexus, Winter's Run, the Archive and Ghost lines
  (FR1-Q6). There is no voice we can add, and no free text the server can send (FR1-Q5).
- **Delivery after the overlay:** our own recaps, faction news, item and bounty names (section 9, FR1-I1/I2).

## 9. What the engine allows (after the research)

| Lever | State | Evidence |
|---|---|---|
| Place squads, respawn per section, time of day, transfers | Yes, server | README; FR7-Q4 (8 s respawn), FR3-Q4 (90 s after a wipe) |
| Serve any disc scenario: a mission as free roam, Venus patrol | Yes | FR7-Q1, FR3-Q1 |
| Travel between scenarios by server beats | Yes (30-50 s load) | FR7-Q1 |
| Walker in patrol | Yes | FR7-Q2 |
| Fallen-Vex hostility | Yes, no server action | FR3-Q4 |
| Scripted encounters, HUD lines, event banners, markers | Yes (markers need captured images) | X287-X289, X252, X519, FR3-Q5 |
| Kill reports: killer, victim, victim's position | Yes (from the victim's console) | FR4-Q4, FR5-Q5 |
| Player positions | No (only the player-monitor volumes and kill reports) | FR5-Q1, FR4-Q5 |
| Loot tables per place and rank, decrypts by tier, vault overflow | Yes (FR2 overlay) | FR2-Q9 |
| Light / effective level | Yes: item level per piece | FR2-Q5 (LIGHT 84 -> plate 26) |
| Armour stat rolls | Yes: node state and seed bytes | FR2-Q6 |
| Weapon perks | Only the item's grid nodes; variety by grid row (live check open) | F620, FR2-Q6 |
| Enemy level | **Yes**: the per-squad-cell level table in package 0x3FA as a content overlay built from the owner's disc (Venus 20-30 by area live; the raid's keys and Earth untouched); squads with no cell key stay at the disc's 0 / 12 | X546, X558, L1 |
| Unit / boss health | No server lever; a boss's death is readable (the actor's Sense +0x30: the Templar, Atheon); an Oracle is an object with 300 health whose death is its own Sense row | ENCOUNTERS_X360 2.1, V2-13, V2-17, V3-8 |
| A Vex reaching a Conflux (sacrifice) | No signal from the client: the server decides by an arrival timer | V2-4 |
| A Guardian in a ring / volume | Yes, by the volume's monitor row (a walk; a teleport is not seen) | V2-23 |
| Chest interactions | Yes: `interaction` 1259 with the object's name hash at bit 99 (chest 1); the Venus chest sends ints [661, 860]; no chest opened live yet | V1-9, V2-19 |
| Per-character state in loot (first kill, checkpoints) | Yes: `items.state_of(char)` saved with the character (boss_first, the Vault ledger) | L2-3, V1-4 |
| A boss squad's own table with the FR2 economy on | Yes, once the handler strips the per-kind table from that squad's kills (`own_tables`) | L2-4 |
| Walked portals | Bubble-level only (stay 12 s; the patrol has no free trigger volume): interactable objects next | L2-8 |
| Level in PvP damage | No effect (flat curves) | FR5-Q2 |
| Hostile players in a patrol | Yes (factions 16 / 17) | FR4-Q3 |
| Players damaging each other in a patrol | **Yes**: members that join a PvE row with factions 16 / 17 hurt and kill each other, no client change (two consoles on Venus) | P7 |
| Take / give items at a death | Yes (worn items excepted) | FR4-Q5 |
| Fireteam above 6 | 8 with two client patches (`patches/game/fireteam_size.json`); 3 consoles shown | FR4-Q1, P9 |
| Second fireteam into a running instance | No | FR4-Q2 |
| Tower vendors Xander, Xur, Saladin | Yes, by host rows | FR6-Q1 |
| Bounty progress bars | Yes (grid row on the object) | FR6-Q3 |
| Exotic quests | Six on disc; chains run in our server code | FR6-Q4 |
| Custom text, names, icons | Names, descriptions, bounty and UI text: **yes** through the content overlay, built per machine from the owner's disc; icons: no (the tile art's source is unknown) | P4, P10 |
| Client memory patches | **Yes**: patch files applied by our Xenia build (boot / while-a-condition / manual), live editor, PS3 -> 360 translation (10 of 13 known ports reproduced) | P10 |
| Text by memory writes at run time | Writes work, no on-screen change seen: not a path | FR1-Q2 |
| Free text over the wire | None | FR1-Q5 |
| "Use" prompts | Not working | X523 |
| New maps, models, voice | No | - |

## 10. Implementation plan

Eight slices. Each ends in something the user can play and has a test gate. Efforts are the research's estimates in
agent person-days (INFERRED). "Xenia build" marks the items that change the play binary: they go one at a time through
`build_xenia.sh` and the standard 300 s FPS check.

| Slice | Content (items) | Effort | Gate |
|---|---|---|---|
| **S0 Loot that works** | Turn on the FR2 overlay in play with the fast XP curve (FR2-I1), Rahool's decrypt live (I2), vault engrams spendable (I3), pool vetting (I9), engram colours (I11); Xander / Xur / Saladin in the Tower (FR6-I1), progress bars (FR6-I2) and the open live checks (FR6-I3); the two mark catalog lines (FR5) | ~5 | The user's own session: blue and purple engrams drop, Rahool gives the rolled tier, Xander's bounties show bars |
| **S1 The Cosmodrome, 1-20** | Free-roam areas as data (FR7-I1), gates and floors (I2), the boss loop to the pickup (I3), portals (I4), the loot-cave window (I5 + FR2-I4), Walkers killable with a drop (I6), the row-level check (I7), Crota's node patch (I8) | ~15 | A fresh character reaches 20 in about 4 h on the route; every area reached on foot; a boss legendary picked up |
| **S2 Venus v1** | Launch layer and director route (FR3-I1..I3), enemy level (the plate census, the level's source in content, then an overlay edit or the AI level poke: I5, possibly a Xenia build), population v1 (I6), world-state hook finished (I7), public events (I8), the Vault gate (I9); Venus tables and Light bands (FR2-I5, I6); the story string bank and the first Venus beats on disc strings (FR1-I4, I5) | ~26 | From the Tower's map to Venus; an area flips by kills and stays flipped after a restart; events run; Light gear drops in its band; fps >= 25 on a lane |
| **S3 The contested zone** | The damage answer (a person at the pad, or the aim harness with a reticle check; FR4-I1), a client lever if needed (FR4-I2, Xenia build), the zone controller (FR4-I3), dynamic factions (I8), the zone economy (FR2-I10), Ember Caves (FR3-I10), fair play in log mode (FR5-I2) | ~15 | Two consoles in Ember Caves: a kill moves the carried loot, an extraction clears it, an AI kill destroys it; no damage outside the zone |
| **S4 The Crucible feels good** | Rewards (FR5-I1), team balance (I3), Rumble for N (I4), Iron Banner / Trials rows (I6), normalised vs gear-on by stats (I7), host choice (I8), mode objects (I9), medals (I10), Control step 1 then zones (I5) | ~24 | A friends' night: 3v3 / 4v4 Clash with balanced teams, rewards on the pages, zero fair-play findings on clean play |
| **S5 A fireteam of friends** | Fireteam 8 pokes (FR4-I4), second-fireteam test (I5), invite broker (I6), open slots (I7), the first two-site test (I9) | ~7 | A friend at another site joins the host's patrol through the broker; 3+ consoles in one world |
| **S6 Our words** | The content overlay and boot poke P1 (FR1-I1, Xenia build), the text and icon pack compiler (I2), icon art tooling (I6), the string reader (I7) | ~9 | A renamed item and a custom bounty text on screen; the delta built on the user's machine from the user's disc |
| **S7 The Tower's depth** | The quest engine (FR6-I4), objectives for shells and steps (I5), custom bounties and rewards (I6), the vendor clock for the weekly reset (I7), Tower North and the hangar vendors (I8), the stand-in's public fallback (I9) | ~12 | Two exotic quests end to end live; a custom zone bounty completes and pays |

**Order.** S0 first (small, server-only, prototypes exist: it fixes what the user's friends would meet first). S1, S5
and S6 can run beside S0 and each other (different files; S6 owns the only early Xenia build). S2 after S0. S3 after
S2's launch layer, S5's group, and the damage answer. S4 can run beside S2. S7 after S6 for text, but its server parts
(I4, I5, I7) can start earlier. The Vault of Glass encounters (`research/vog360/PLAN_VOG360.md`) close each arc and
continue after S2's Vault gate.

**First playable milestone ("friends night 1"):** S0 + S1 (the dome, dome C and the cave at least) + S2 (launch, director
route, population, world state) + S5's invite broker: level up in the Cosmodrome, take the Tower's map to Venus, fight
for Ishtar. About 35-40 agent days before it, of which much runs in parallel.

**Xenia builds in the plan:** the content overlay (S6), possibly the enemy-level poke (S2, FR3-I5) and the player-damage
lever (S3, FR4-I2). Batch them where they are ready together. The enemy level is the plan's biggest risk: if neither the
content route nor a poke works, Venus stays a level-10 world and the 20-30 grind leans on the zone and the Vault.

### 10b. Status after the build (2026-10-11; workflow frontier-build, research/impl/p<n>/NOTES_P<n>.md)

| Slice | State | In your default session |
|---|---|---|
| S0 Loot that works (P1) | Done: decrypts by tier (six live decodes), loot by enemy rank, blue and purple engrams, Light from item level (LIGHT 46 -> plate 23), fast XP curve, marks | **on** (`server/layers/econ.txt`) |
| S0 / S7 The Tower (P2) | Xander, Xur, Saladin; bounty bars and "n OF m COMPLETED"; six exotic quests (8 of 10 hand-ins live; the last exotic hop blocked by a full bucket in the test account); six custom bounties on events; weekly vendor seed | **on** (`tower.txt`) |
| S1 Cosmodrome 1-20 (P3) | Four of eight areas live; boss tables with a guaranteed legendary and a vault fall-back; cave window on the server; pickup, Walker kill, four areas and portal loads not shown | opt-in (`cosmodrome.txt`, needs `--chain-pokes`, `--crucible off`) |
| S2 Venus v1 (P5) | Director route (~60 s), fixed start, population v1, live flips with HUD lines, persistence across restarts, enemy retakes, the Vault gate | **on** (`venus.txt`); the Vault gate opt-in (`venus_vault.txt`) |
| S2 Enemy level (P6) | Level source found (package 0x3FA); levers built, not proven; Venus public events built, waves not shown live | opt-in, experimental (`venus_level.txt`) |
| S3 Contested zone (P7) | Player damage works in a PvE row; with two consoles: enter, carry, kill hand-over, extraction roll, exit; AI-kill destroy shown with one console | opt-in (`zone.txt`): it makes all of Patrol Venus hostile while on |
| S4 Crucible (P8) | Rewards on the end banner, fair-play ledger (log), normalised 513/150 vs gear-on, Iron Banner week, ammo objects, medals; 2-3 console Clash not run | **on** with the Crucible layer (`crucible.txt`) |
| S5 Fireteam of friends (P9) | Three consoles in one patrol through the invite broker, capacity 8; two-site simulation's game stage; second fireteam into a running instance: no | opt-in (`fireteam.txt` + `--patch-set fireteam_size` on every console) |
| S6 Our words (P4 + P10) | Renamed items, bounty text, UI strings live; three Venus story frames as data; icons not | opt-in text packs (`tools/xtext.py prepare <pack>`) |
| Patch layer (P10) | Applier, overlay, `xpatch.py` editor and translator; FPS bar held with nothing set | binary in use; patch sets opt-in (`--patch-set`) |

Next, in order: the enemy-level lever (two short sessions: the overlay alone, then the crash bisect); a friends' night that tries the
Crucible with 2-3 consoles, the zone and the fireteam of 8; the remaining Cosmodrome areas and the boss pickup; a hot-Venus row and a
walking route into Ember Caves so the zone can be on by default; item icons.

### 10c. Status after the loop build (2026-10-12; workflow e2e-loop, research/loop/PLAN_LOOP.md, NOTES_L1 / L2 / V1-V3; X558-X562)

| Package | State | In your default session |
|---|---|---|
| L1 Venus levels | Done: the level overlay from the owner's disc; Venus 20-30 by area live (nine sessions, no crash, 29 fps), Earth and the raid's keys unchanged, the factor matrix read in the world, a level-24 player damages 22 and (less) 26 | **on** (`--venus-levels auto`: the prepare step runs at launch; `server/layers/frontier_levels.txt`) |
| L2 Cosmodrome | Done: all eight areas live by walked portal and back, twelve boss tables with their own legendary (first kill guaranteed, then 25 %), one picked up by touch, the cave's kill round, composes with the Crucible | **on** (`--cosmodrome auto`, turns the chain pokes on) |
| V1 Vault spine | The generator, the layers, the Spire with Praetorians to its completion, the gate, the cave, the checkpoints, the eight tables; not shown: a chest opened, the door's visible opening, the Ruins' Vex at 27-30 | **on** for `--activity raid` and behind the Waking Ruins gate (`--vault auto`; `--vault solo` for one guardian) |
| V2 The Templar's Well | Confluxes (arrival rule), Oracles (objects with health), the Relic, the Templar's fight and death live (`vault:templar` granted); the way on only as an order; the Venus chest's payout unproven | **on** with the Vault (`vault_well.txt`) |
| V3 Gorgons and Atheon | Atheon's whole fight live twice (spawn, rewind, waves, the west pocket, seven Oracles, the death in the window, `vault:atheon`, the chain out); the Labyrinth crossed under the gaze rule; the exit volume unconfirmed, no chest reached, the puzzle a transfer, the Gatekeeper passed | **on** with the Vault (`vault_gorgons_atheon.txt`; the exit's manual fallback is in TEST_LOOP.md) |

Next, in order: open one chest live (chest 1, then the Venus chest's [661, 860] beat and the Gorgon chests' hashes); the Labyrinth's exit
volume (/85) from one more walk; the Spire's cell-less Vex at 27-30; a six-player Vault night; the Gatekeeper; the door's visible opening; the
puzzle on foot (people); Walker kills with a gun; interactable-object portals.

### 10d. After the playtest (2026-10-12/13; research/playtest/PLAN_PT1.md, NOTES_PTA / PTB / PTC; X568-X575)

| Note | State | In your default session |
|---|---|---|
| Instance enter / leave | Our words on the patrol HUD (renamed patrol-mission titles); drawn 10-30 s late; nothing inside an instance | **on** (`instance.txt` + the `instance` text pack) |
| Golden chests | 1-3 Strange Coins per chest per week; offline with the user's two real openings | **on** (`cosmodrome.txt`, `gold_chests`) |
| Restoration out | Out of free roam (tutorial layer keeps it); the map node needs a client change | **on** |
| Day and night | 40-minute wall-clock cycle; live in an accelerated test and in the user's session | **on** (`day_cycle`) |
| Stuck enemies / the Refinery's Hive door | Doors the story scripts open + the Refinery objective sent; the Hive still do not come out | **on**, not solved |
| The Grottos | Patrol bubble 15 (and 1 5 10 14 16 17 18 21) built from the disc; 10-11 units live | **on** (`cosmo_objects.txt`) |

Open decisions (TEST_PT1.md): a line inside an instance (rename the story objective, or a Xenia-drawn notice); the Restoration node; the next step for the
stuck Hive (read the door state, try the objective's tasks, or stop placing squads behind closed doors in free roam).
The instance-line decision is settled by PT2 (a Xenia-drawn notice, 10e).

### 10e. After the second playtest (2026-10-13; research/playtest/PLAN_PT2.md, NOTES_PT2A-E, NOTES_PT2INT; X582-X591)

| Note | State | In your default session |
|---|---|---|
| Countdown at a gateway | Xenia overlay fed by the server's notice hub; the countdown ends at the load (0.4-0.5 s) | **on** (`XDR_NOTICE`, `instance.txt`) |
| Back where you entered | Coarse (the gateway's bubble) then exact (teleport to the saved point, 3 m outside); no re-arm for 30 s | **on**; exact needs `--pine xenia` (play's default) |
| The Lunar Complex's light | The dark room was the Breach; its control switched on: dim, geometry visible | **on** (`cosmo_light.txt`); full light = client patch, not built |
| FOV 105 | Camera settings record scaled (hip 105, ADS 70, weapon unchanged) | **on** (`--fov`, default 105) |
| Lock the map nodes | Launch-status cave: 64 rows open (Tower, Cosmodrome and Venus patrols, Crucible, Vanguard playlist); the rest refuse LAUNCH | **on** with the frontier (`--map-lock`); no padlock drawn |
| The Grottos in instances | `instance_fill`: open-world squads in the areas' unpopulated bubbles | **on** (`cosmo_objects.txt`) |

Open decisions (TEST_PT2.md): the padlock look; the Vault of Glass node (locked; the Waking Ruins gate works); the Breach at full light (client patch);
the notice font; the hub address for remote friends; the Windows build of the notice code; the leftovers in the instance fill.

### 10f. After the third playtest (2026-10-13/14; research/playtest/PLAN_PT3.md, NOTES_PT3A-D; X592-X596)

| Note | State | In your default session |
|---|---|---|
| Leaving an instance | Inside bubbles per area; outside: LEAVING <AREA> / TURN BACK TO STAY 10 s, then the way back to the gateway point; boss squad wiped: <BOSS> SLAIN, 20 s, then the way back (every player in the area) | **on** (`instance.txt`) |
| The crash at 0x8301DC08 | A guard skips a Wwise call on a freed voice; root cause open | **on** (`wwise_guard.json`) |
| Sprint FOV | Fixed in round 2 (2ebc3d2, X600): the FOV patch scales the camera global's clamped FOV, so the sprint keeps the wide view | **on** (`--fov`) |
| Ghost light | Fixed in round 2 (93ccc8a, X604): the per-frame ghost-light query takes the on path inside a box around the Breach | **on** (`--ghost-light`) |

### 10g. After the economy pass (2026-10-14; research/econ/PLAN_ECON.md, NOTES_EC1-EC10; research/npe/; design/economy/ECONOMY.md section 12)

| Item | State | In your default session |
|---|---|---|
| Special Orders: ten emblems | 33 of 43 emblem offers hidden by their flags; the screen shows ten (live) | **on** (`tower.txt`) |
| Crucible post-game drops | win legendary 10 % / exotic 1 %, loss / draw 5 % / 0.5 %, Iron Banner x2, at the Crucible band; a forced exotic live in the inventory; shown by a MATCH REWARDS notice (the game's REWARDS column cannot be filled from the server) | **on** (`crucible.txt`) |
| Income for every currency | Vanguard Marks, Motes, Strange Coins, mission items, Vanguard / Iron Banner reputation, rank-up engrams on 43 game events (live grants seen for bosses, Atheon, extraction, Iron Banner) | **on** (`econ.txt`) |
| Crucible Marks | 8 / 5 / 5 a match (was 3 / 2 / 2) | **on** (`crucible.txt`) |
| Vendor rules | engram twins, row 24 and Encoded refused, stack caps, missive notice, purchase stage (offline-tested) | **on** (`econ.txt`) |
| Item levels | bought gear has Light (21 / 24 / 26, Speaker 25, quest exotics 26); below level 20 an item is sent at the character's level (live) | **on** (`econ.txt`) |
| The Crucible Master | open (universe node 247; the Cryptarch's four forced nodes removed) | **on** (`econ.txt`) |
| One weekly clock | Tuesday 17:00 UTC everywhere | **on** |
| Tower North on foot | loads by walking north from the plaza (live) | as the game does |

### 10h. After the fourth playtest (2026-10-15; research/playtest/PLAN_PT4.md, NOTES_PT4A-C; X622-X624; the user's sheet research/playtest/TEST_PT4.md)

| Note | State | In your default session |
|---|---|---|
| Orbit and the fly-in at the default FOV | `fov.json` is a world patch: stock in orbit, the fly-in and loads, 105 in the world | **on** (`--fov`) |
| The sparrow's FOV glitch | The scale moved to the projection copy that every camera path passes (incl. the default-72 path); the sparrow itself not seen by our bots | **on**, check by hand |
| Remove the Lunar Complex | Activity 135 and gateway 8 gone; bubble 8 stays sealed as on the disc | **on** |
| The Terrestrial Complex's doors | Open rows sent for patrol bubble 9's two doors (accepted by the client); not seen open; a shutter blocks the way | **on**, check by hand |
| The gateway cancel | Gateways are a spot + 6 m: walk out and it cancels at once; the jump needs a fresh in-range position | **on** |
| The way back lands far away | 6 of 6 far returns held in tests; a stepped fallback added; your failure not reproduced | **on** |

### 10i. After the fifth playtest (2026-10-15; research/playtest/PLAN_PT5.md, NOTES_PT5A-E2; X625-X628; the user's sheet research/playtest/TEST_PT5.md)

| Note | State | In your default session |
|---|---|---|
| Open the Lunar Complex's back shutter (to the Mothyards) | Opens on arrival in patrol bubble 8 (the Hive dome's d_door row) | **on** |
| The Terrestrial Complex's shutter | Static map geometry (no server-addressable object); the Last Array's beacon stands in front of it | the beacon is the way in |
| The Ghost as a light in dark parts, across the Cosmodrome | The server pushes surveyed dark boxes per area and day / night (patrol 17 / 27 at night, four areas); our Xenia writes them | **on** (`--ghost-light`) |
| Enter / leave instances by interacting with an object, fireteam leader | Beacons (our Xenia: a light beam and the area's name; "HOLD [X]") at the entrances and inside each area; the leader takes the fireteam in and out; all six areas proven end to end (X628); FPS bar met with it on | **on** (`--beacons`) |
| "Get patrols in" (patrol missions from the disc's beacons) | The patrol session's PLAN_PATROL PTR-3 / PTR-4 (not this pass) | - |

## 11. Decisions

### 11a. Made by the user

| Date | Decision |
|---|---|
| 2026-10-10 | Embrace change: our own game rules and content; keep Destiny's flavour with modern twists |
| 2026-10-10 | Persistent worlds, with world events, factions, PvP and PvE elements; best gear rolls from the world |
| 2026-10-10 | Fast levelling to 20; Light 20-30 after that; the Cosmodrome is the levelling and learning ground with opened areas, more Walkers and bosses that drop chosen legendaries |
| 2026-10-10 | **Venus is the frontier**; the Vault of Glass is the final frontier |
| 2026-10-10 | **A contested zone with PvP on** in the frontier for the 20-30 grind, "marathon style"; test it |
| 2026-10-10 | **Scale: 6-8 people in a world** with friends; massively multiplayer later; a public release is planned |
| 2026-10-10 | The Crucible must feel good before release; world gear in PvP is a main draw |
| 2026-10-10 | The Tower: custom bounties; Xander (or a character) at the bounty board as the bounty provider; exotic quests |
| 2026-10-10 | Fix the engram economy; bring the loot cave back |
| 2026-10-10 | Its own story, inside the Destiny brand: fan fiction of what could have been |
| 2026-10-12 | Playtest notes: an on-screen signal when entering / leaving an instance; golden chests pay (1-3 Strange Coins to start); Restoration (the warp drive) only in the tutorial; day and night in the Cosmodrome; enemies must leave their spawn rooms; the Grottos populated |
| 2026-10-14 | Special Orders sells about ten emblems; the Crucible's post-game rewards roll legendaries with a small exotic chance; a full economy pass with no loose ends (research/econ/PLAN_ECON.md: decisions D1-D18 taken as defaults) |
| 2026-10-16 | **Progression is earned** (the new-player pass; research/npe/PLAN_PROGRESSION.md): abilities at the 1.00 pace (grenade 2, jump 3, Super 4), switched on by the server with a notice; the second subclass at 15; gear is not upgraded on equip, "but pretty cheap and fast to level up weapons": upgrades cost dismantle materials; characters that exist keep what they have |

### 11b. Open, with the default the plan uses until the user decides

| # | Question | Default |
|---|---|---|
| 1 | Story frame: A The Gatekeeper's Price, B Praedyth's Timepiece, C Osiris Sends You, or a mix | none; the string bank (FR1-I4) works for all three |
| 2 | Pace to level 20 | about 4 hours |
| 3 | Light caps by place | Venus patrol 24, the zone 28-29, only the Vault 30 |
| 4 | A drop into a full bucket | goes to the vault |
| 5 | Group size | 6 (no pokes); 8 when the pokes are tested |
| 6 | The zone if player damage needs a Xenia feature | build the lever (about 3 days); meanwhile a timed round on the Crucible's Venus map with the extraction rules |
| 7 | Gear-on vs normalised | equal stat totals in normalised playlists, real totals in gear-on |
| 8 | Fair play | log only for friends; drop rejected reports later |
| 9 | Free-roam areas on the map | their own rows; the story stays on the node |
| 10 | Area boss loot | one fixed legendary per boss plus a small curated roll |
| 11 | Xur and Saladin | always in the Tower (one more session separates them) |
| 12 | Exotics | the six disc quests, Xur and the rarest tables |
| 13 | Landing on Venus | Ishtar Cliffs |
| 14 | Disc HUD wording before our own text | acceptable for the first slices |
| 15 | Control zones vs Crucible polish | polish first (S4 order above), Control after its one experiment |
| 16 | Bounty experience: the tooltip shows the disc's value, the turn-in pays x0.165 | keep x0.165 (level 20 in about 4 hours); "pay what it shows" = about 2 hours |
| 17 | The game's own REWARDS column on the Crucible post-game | leave it (a notice shows the rewards); filling it needs the rows' reward data changed client-side |
| 18 | The full bounty board below level 12 (node 1671, research/npe/NOTES_BV1.md) | the disc's gate (six tiles below 12); it now fits in the universe list if wanted |

## 12. Out of scope for now

- Worlds of hundreds of players (the fallback of section 7 is the path: many instances, one world state).
- macOS clients.
- Release logistics: the Windows client, hosting at scale, and the legal and brand questions of a public release.

## Change log

- v0 (2026-10-10): identity, pillars, journey, systems in draft, constraints, the user's decisions.
- v1 (2026-10-10): research FR1-FR7 composed: progression and Light numbers, the economy fix, the Cosmodrome areas, Venus
  launched and mapped, the contested zone's site and rules, the Tower (Xander, progress bars, exotic quests), the
  Crucible's real levers, the group as one fireteam, story frames and delivery; implementation plan S0-S7; open
  decisions with defaults. Follow-ups the same evening: enemy level is content, not the row (X546); the patrol-damage
  run was void (X547).
- v1.1 (2026-10-11): the frontier build (P1-P10, research/impl/PLAN_IMPL.md): section 10b status, section 9 rows (player damage
  in a patrol, text, patches, fireteam, enemy level's source).
- v1.2 (2026-10-12): the loop build (L1, L2, V1-V3, research/loop/PLAN_LOOP.md): section 4 (the enemy-level lever solved by the
  content overlay, the 20-30 map, the factor matrix, the Light bands as built), 6.1 (all eight areas, walked portals and the ladder,
  twelve boss tables and the first-kill rule, the pickup), 6.2 (Venus at 20-30, the gate), a new 6.6 (the Vault of Glass: route,
  encounters, checkpoints, loot, what is open), section 9 rows, 10c status, the test sheet design/TEST_LOOP.md.
- v1.3 (2026-10-13): the playtest of 2026-10-12 (PT1): 6.1 (seven areas, golden chests, day and night, the Grottos, doors, instance lines), 10d.
- v1.4 (2026-10-13): the second playtest (PT2): 6.1 (Xenia-drawn notices with the countdown, the way back to the entry point, the Lunar Complex name,
  the Breach light, the instance fill), 10e (with FOV 105 and the map lock), 10d's instance-line decision settled.
- v1.5 (2026-10-14): the third playtest (PT3): 10f (leaving an instance by turning back or after the boss, the crash guard; sprint FOV and the
  Ghost light open).
- v1.6 (2026-10-16): earned progression (section 4, decision 11a): abilities, the second subclass and gear upgrades are earned; upgrades cost dismantle materials.
