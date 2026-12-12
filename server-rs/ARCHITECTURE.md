# server-rs: architecture and ownership

THE FRONTIER game server in Rust: today's Python server (destiny_re/server + XeniaDestiny/server/handlers, ~71k lines) ported to an
event-driven design. Why and the milestones: `../research/server_rs/PLAN_SERVER_RS.md`. The evidence that drove it:
`../research/playtest/pt_20261026/NOTES_STALL.md` STALL2-10 .. STALL2-13 (per-link Python threads, a tick before every client frame,
14 `on_tick` wrappers per tick, one core for every player).

This file is the contract between the five owners of wave 1. Change it only through COORDINATION.md (section 8).

## 1. Principles

1. **Nothing waits behind anything else.** A player's bytes are read, decrypted and decoded as they arrive, on that link's own task,
   whatever any instance or service is doing. Game logic never runs on an I/O task; I/O never runs inside game logic.
2. **Events, not polling.** Work happens because a message arrived or a timer that somebody scheduled fired. An idle player and an
   idle instance cost nothing. There is no "tick" that every link runs on a schedule.
3. **Sans-IO cores.** Every protocol and every rule set is a plain state machine: input (bytes, a decoded message, an event, the
   current time) -> outputs (bytes, messages, events, timers to set). No sockets, no async, no clock reads, no global state inside.
   The async shell (frontier-server) only pumps. This is what makes the cores deterministic, replayable (recorded prod traffic) and
   testable without a network.
4. **Single owner per state.** Each piece of mutable state belongs to exactly one actor (a link, a player, an instance, a service);
   others change it by sending that actor a message. No locks around game state. Read-mostly data (content tables, the schema,
   settings) is immutable and shared (`Arc`), replaced as a whole on reload.
5. **Bounded everything.** Every mailbox and queue has a capacity and a stated policy when full (wait, drop + count, or close the
   link). A slow client fills only its own queue.
6. **Failure is local.** A panic inside one actor ends that actor (an instance's members get the host-loss path they get today),
   is logged with its reason, and never takes the process down.
7. **Byte parity where the client can see it.** The client is fixed; the server is the variable. Every wire output is proven equal
   to the Python server's (vectors, recorded prod traffic, the client's own parsers in Unicorn) before it ships.
8. **The tools keep working.** server.jsonl keeps the notes and fields that xbugtrace.py, opsagent, go_delay.py, acklag_local.py,
   peer_watch and the deploy smoke read.

## 2. Crates and owners (wave 1)

| crate | owner | what | depends on |
|---|---|---|---|
| `frontier-actor` | W4 | actor runtime: `Actor`, `Addr`, bounded mailboxes, timers, supervision, metrics, typed event bus | tokio |
| `frontier-connect` | W1 | sans-IO: SRX1 identity line, protocol sniffing, BAP framing, sign-in key exchange + AES-128-GCM session, HTTP sign-on / Demonware auth / content manifest, Demonware lobby | - |
| `frontier-codec` | W2 | the definition-driven bit codec (images and values), its schema extracted once from the EBOOT (`tools/`, `data/`), the WorldServer message catalog | - |
| `frontier-ah` | W3 | activity-host messages: envelope, kinds, client images and deltas, sensor rows, membership / authority / snapshot / state bodies | frontier-codec |
| `frontier-instance` | W5 | the activity instance as a pure event-driven state machine (domain types, no wire bytes) + the `Feature` API | - |
| `frontier-server` | W4 | the binary: listeners, connection tasks, link / player / instance actors, routing, persistence, JSONL log, config (wave 2: the library is `frontier-shell`, the binary `frontier-server`, section 9) | all |

Wave 2 (after wave 1 reports; owners assigned then): the replay / differential / load harness (`frontier-replay`), the ah adapter
between frontier-ah and frontier-instance, the WorldServer services (worldserver.py, items.py, loot.py, ...), the features
(the 82 XeniaDestiny handler modules), the world services (fireteams, roster, chat, notice hub, admin).

## 3. Runtime topology (frontier-actor + frontier-server)

```
 gateway --TCP+SRX1--> Listener(funnel | notice)
                          |  accept (caps per player / total)
                          v
                    ConnTask ── read SRX1 line, sniff first bytes ──┬── HTTP  -> HttpService (sign-on, DW auth, manifest)
                                                                    ├── raw   -> LobbySession (Demonware 3074)
                                                                    └── BAP   -> LinkActor
 per BAP link (as built in wave 1, W4-5 / W4-6):
   ReaderTask: socket -> BapDecoder (framing only) -> LinkActor mailbox (bounded 1024; full = close link, logged)
   LinkActor:  frontier-connect's SignInServer (one GCM session: open, the sign-in answers, the client's reply-order rule, seal;
               microseconds), then ROUTING ONLY by BAP message type -> WriterTask queue (bounded 2048; full = close link)
   WriterTask: queue -> socket (the only writer of that socket)
 Rule (measured, NOTES_W4 W4-6): a LinkActor never runs game logic. Anything that can take milliseconds (an instance, a player's
 WorldServer work) is its own actor placed off the I/O runtime (Placement::OwnThread or a logic runtime): 200 ms of blocking
 inside one LinkActor raised every other link's p99 from ~13 ms to ~154 ms; the same work in its own actor left them flat.
 Actors yield after 1 ms of handling or 64 messages (8f8aeb4), so one busy actor cannot hold a worker.

 LinkActor --(c->ws req)--------------> PlayerActor (one per signed-in XUID: account, characters, inventory; WorldServer)
 LinkActor --(c->ah mgr / c->ah not)--> InstanceActor (one per activity instance: frontier-instance + features + ah adapter)
 InstanceActor --(h2c messages)-------> member LinkActors (try_send; a full link queue drops that member's link, logged)
 everything --(WorldEvent)------------> EventBus --> subscribed services (titles, bounties, ops stats, peer watch, ...)
 Store actor: write-behind of state files (atomic: temp + fsync + rename + .prev, statefile.py's rules), on a blocking pool
 Log actor: server.jsonl writer, batched; callers never block (a full queue counts drops)
 Directory: who is where (players, links, instances) for routing and admin; read-mostly, updated by the owners' messages
```

### 3.1 frontier-actor contract (W4 owns the names; the shape is binding)

```rust
pub trait Actor: Send + 'static {
    type Msg: Send + 'static;
    fn started(&mut self, _ctx: &mut Ctx<Self>) {}
    /// Synchronous on purpose: no .await inside an actor. Async work (a file write, a DNS lookup) is handed to a task
    /// that answers with a message.
    fn handle(&mut self, msg: Self::Msg, ctx: &mut Ctx<Self>);
    fn stopped(&mut self, _why: &Exit) {}
}
pub struct Ctx<A: Actor> { /* now(), addr(), schedule_after(Duration, A::Msg) -> TimerKey, schedule_at(Instant, ..), cancel(TimerKey), stop() */ }
pub struct Addr<A: Actor> { /* try_send(msg) -> Result<(), SendError<Msg>> (Full | Closed); send(msg).await; recipient<M>() */ }
pub fn spawn<A: Actor>(actor: A, opts: MailboxOpts /* name, capacity */) -> (Addr<A>, ExitHandle);
pub enum Exit { Stopped, Panicked(String), MailboxClosed }
pub struct EventBus<E: Clone + Send> { /* subscribe(Recipient<E>, filter) ; publish(E) never blocks; per-subscriber drop counters */ }
```
- Timers come from the actor's own timer queue (tokio_util `DelayQueue` or equivalent); a cancelled timer never fires.
- Tests run on tokio's paused clock (`#[tokio::test(start_paused = true)]`): deterministic timer order.
- Metrics per actor: messages handled, mailbox high-water, handle time sum / max; a snapshot API for `*_stats` log lines.

## 4. Wire (frontier-connect, frontier-codec, frontier-ah)

All three are sans-IO and allocation-conscious. They never panic on input: malformed bytes are an `Err`, and every decoder has a test
that feeds it truncated and random input.

- **frontier-connect (W1).** References: `destiny_re/server/sre_server/{bap.py,wire.py,aes.py,server.py (sniffing, SRX1)}`,
  `destiny_re/server/handlers/{bap.py,signon.py,auth.py,lobby.py,stun.py}`, `sre_server/content_manifest.py`, `game/BAP_SIGNIN.md`,
  `server/research/{bap_signin.md,demonware_auth.md,demonware_lobby.md}`. Vectors: `destiny_re/server/tests/{bap_vectors,lobby_vectors}.json`,
  the selftest checks. Shape: `BapDecoder::push(&[u8]) -> frames`, `encode_frame`, `SignInServer` (on_frame -> actions: send /
  established(keys) / close), `GcmSession { seal(), open() }` with its nonce counters, `parse_srx1()`, `sniff()`; HTTP and lobby as
  request -> response functions over plain structs.
- **frontier-codec (W2).** References: `destiny_re/tools/{ws_schema.py,ws_codec.py}`, `sre_server/pb.py`, `game/WORLDSERVER.md`.
  The schema is extracted ONCE by a Python tool in `crates/frontier-codec/tools/` (reusing ws_schema.py / ah_ref.py, which read
  `destiny_re/game/EBOOT.elf`) into `crates/frontier-codec/data/schema_41375.json`, committed; the server never reads the EBOOT.
  The codec: `Schema::load`, `Definition`, `Image { bytes, presence }`, `Value` (nested, keyed by struct offset as in the Python),
  `encode_image / decode_image`, `encode_value / decode_value`, quantised reals, counted structs, attachments; the WorldServer
  catalog (message number -> request / response definitions). **W2 publishes this API (types + signatures, `todo!()` bodies
  allowed) before anything else; W3 builds on it.**
- **frontier-ah (W3).** References: `destiny_re/tools/ah_ref.py`, the wire parts of `destiny_re/server/sre_server/activityhost.py`
  (`_notify`, `_step`, `_membership_body`, snapshot / authority / time-of-day builders), `game/ACTIVITY.md`,
  `server/research/activity_host.md`. Vectors: `destiny_re/server/tests/ah_vectors.json`. The envelope
  (`u8 1 | u64 session | u32 kind | u32 length | body`), the C2H / H2C kind tables, client images with presence / delta flags,
  sensor rows, replicate_membership, sensor_auth_update (authority table, rows, snapshot flag), join_result, entity_slots_allocated,
  global_activity_state, world_globals_state.
- **Parity corpora.** The pulled prod logs (`XeniaDestiny/server/state/aws_pull/*/server/server*.jsonl*`) hold the decrypted body
  of every activity message (`ah_client` / `ah_send` lines, `body_hex`, plus the Python's decoded `value`) and WorldServer traffic.
  Each codec owner extracts its own corpus into `server-rs/corpus/` (git-ignored: real players' traffic) and proves: decode equals
  the Python's decoded form, encode(decode(bytes)) == bytes. Report the counts.

## 5. The instance (frontier-instance, W5)

The heart of the server and the part the Python mixed most with I/O. Here it is a pure state machine over DOMAIN types:

```rust
pub struct Instance { /* members, bubbles, rows / acks, holders, entity slots, epochs, timers wanted, ... */ }
impl Instance {
    pub fn handle(&mut self, now: Millis, input: Input) -> Vec<Output>;   // or an Outputs sink; deterministic for (state, now, input)
}
pub enum Input  { Join{..}, Leave{..}, ClientRecord{member, record: TransferRecord|Refresh|Abdicate|Sense|Kill|Death|..}, Timer(TimerId), Command(..) }
pub enum Output { Send{to: MemberId, msg: HostMsg /* domain form: Membership{..}, Authority{..}, Snapshot{..}, ... */}, SetTimer{..}, CancelTimer{..}, Event(WorldEvent) }
```
- No wire bytes here: the wave-2 ah adapter maps `HostMsg` <-> frontier-ah messages. No clock reads: `now` is an input. No RNG
  without a seed in the state.
- **Features replace the monkeypatching.** The Python's handlers replace Engine methods at import (14 wrap `on_tick`, 11
  `_script_event`, 5 `_beat_tick`, 5 `_respawn_policy`, ...; `engine.__dict__` is used 78 times). Here a feature is a value
  registered on the instance, in an explicit order, that receives instance events and acts through a narrow API:
  ```rust
  pub trait Feature: Send {
      fn name(&self) -> &'static str;
      fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>);   // joins, leaves, bubble entries, sense rows, kills, deaths, timers, commands
  }
  ```
  `InstanceApi`: read-only view of the instance, `send` / `broadcast`, `schedule` / `cancel` (feature-owned timers), the defined
  mutations (place, beat, respawn policy, ...), `publish(WorldEvent)`. W5 designs the event set and the API from what the handlers
  actually hook (survey `XeniaDestiny/server/handlers/*.py`), documents the mapping, and proves it with two or three handlers'
  behaviour as test features.
- References: `destiny_re/server/sre_server/activityhost.py` (Instance, Engine), `XeniaDestiny/research/mp360/BUBBLE_PROTOCOL.md`,
  `destiny_re/server/research/multiplayer.md`, the tests `destiny_re/server/tests/test_{bubble_authority,bubble_protocol,epoch_lockstep,gone_owner,dc1_presence}.py`
  (port their scenarios as Rust tests on the domain types), NOTES_STALL.md for why the timing matters.

## 6. Config, logs, persistence (frontier-server, W4)

- **Config**: the server reads today's composed settings (`XeniaDestiny/server/run.sh`, `make_rules.py`, `server/composed/*.txt`,
  `destiny_re/server/sre_server/__main__.py` DEFAULTS, the rules JSON) with the SAME keys, so the layer files keep working. One
  loader produces an immutable settings map; each module deserialises its own typed struct from it, with the Python's defaults.
- **Log**: JSONL with the Python's envelope (`ts`, `wall_us`, `seq`, `event`, `conn`, `note`, fields) and the same note names for
  what the tools read. Hex bodies off by default on public worlds. Every link reports `bap_link_stats`-style lines.
- **Persistence**: today's state files, read as they are (accounts, characters, inventories, vaults, titles, mutes); writes through
  the Store actor with statefile.py's atomicity rules.

## 7. Engineering rules (everyone)

- Rust 2021, `cargo fmt`, `cargo clippy -p <crate> -- -D warnings` clean, `unsafe` forbidden (workspace lint). Errors with
  `thiserror` in libraries; no `unwrap` / `expect` on input-derived data; no `println!` in libraries (tracing).
- Doc comments say what the client or the Python does and where that was established (file, function, finding), the way the
  Python's comments do. Prefer clear names over comments; keep comment density moderate.
- Tests live next to the code (`#[cfg(test)]`) and in `tests/`. A port of a Python behaviour cites the Python function it mirrors.
- **Every cargo, python and benchmark command runs under `server-rs/tools/capped.sh`** (e.g. `tools/capped.sh cargo test -p
  <crate>`): all server-rs work shares a 14 GB slice with no swap, each command gets `CAP` (default 4G; `CAP=6G` for a release
  build or a corpus run). The machine froze twice on 2026-10-28 (hard resets) while five owners worked here; a runaway job must be
  killed, not freeze the user's machine. Stream corpora and logs; never load a whole corpus or log into memory.
- **Disk**: the disk is shared with the user's games and other sessions and was at 100 % on 2026-10-28 (server-rs/target 26 GB).
  Debug builds keep line tables only and no incremental cache (root Cargo.toml). A build from a separate worktree (e.g. a clean
  HEAD for a gate binary) uses `CARGO_TARGET_DIR=server-rs/target-gate` (one shared release dir) and the worktree is removed
  afterwards. Check `df -h /` before any large build or corpus run; below 10 GB free, stop and tell the orchestrator.
- Build and test only your crate (one shared target dir; cargo serialises builds; `.cargo/config.toml` caps jobs at 4). Never
  `cargo clean`. Disk is ~98 % full: no large artefacts; corpora capped (a few hundred MB total, compressed). /tmp is wiped on a
  reboot: `/tmp/uc_venv` is rebuilt with `python3 -m venv --system-site-packages /tmp/uc_venv && /tmp/uc_venv/bin/pip install unicorn`.
- New dependency: add it to YOUR crate's Cargo.toml (not the workspace root); prefer the workspace's common set; justify anything
  heavy in your notes.

## 8. Ownership, coordination, commits

- Each owner edits only its own crate directory (and its notes file). Everything else in the repo is read-only, in particular
  `destiny_re/`, `XeniaDestiny/server/`, `launcher/`, the root `Cargo.toml` (ask the orchestrator).
- `COORDINATION.md` is the board: API published / changed, requests to another owner, blockers. Append only, dated, signed (W1..W5).
  Urgent cross-owner questions go to the orchestrator (main session), which relays.
- Commits: in the XeniaDestiny repo, your own paths only, tests of your crate passing:
  `git -C XeniaDestiny add server-rs/crates/<crate> server-rs/notes/NOTES_<Wn>.md` (a pathspec commit alone leaves NEW files out),
  then `git -C XeniaDestiny commit -m "server-rs/<crate>: ..." -- server-rs/crates/<crate> server-rs/notes/NOTES_<Wn>.md`
  (never `git add -A`, never anything outside your paths; on an index.lock error wait and retry). Never push.
  `Cargo.lock` and `COORDINATION.md` are shared: the orchestrator commits them.
- Notes: `server-rs/notes/NOTES_<Wn>.md`, numbered entries `<Wn>-1, -2, ...`, VERIFIED (with the test / command / file that shows it)
  or INFERRED.

## 9. Wave 2: from parts to a playable server (owners V1..V5)

Wave 1 delivered the parts (W1..W5, all DONE; NOTES_W1..W5). Wave 2 assembles them into a server a console can play on: sign on,
reach orbit, launch patrol, cross bubbles with AI spawned, kills credited, loot in the inventory. The 81 XeniaDestiny handler
modules (cosmo roam / defend, beacons, fireteams, darkness, raids, Crucible, chat, admin, economy, ...) are wave 3.

### 9.1 Crates and owners

| crate | owner | what |
|---|---|---|
| `frontier-shell` | V1 | the shell library W4 built (split out of frontier-server 2026-10-28 so service crates can depend on it) |
| `frontier-server` | V1 | the binary: wires the shell with every service; the ONLY place services are assembled |
| `frontier-connect`, `frontier-actor` | V1 | wave-1 crates, maintained by V1 |
| `frontier-host` | V2 | the activity host: frontier-ah <-> frontier-instance adapter, InstanceActor, 0x06 launch / instance selection / join / supersede, scenario + sensor-dump content, `ah_send` / `ah_client` log lines |
| `frontier-ah` | V2 | maintained by V2 |
| `frontier-world` | V4 | the WorldServer: login -> characters -> orbit -> launch, then inventory, loot, vendors (worldserver.py, items.py, loot.py, gamestate.py, custom_items.py, bounties.py) |
| `frontier-codec` | V4 | maintained by V4 |
| `frontier-features` | V5 | content on the Feature API: mission scripts / beats, sandbox, encounters, monitors, combat (kill credit, squad wipes, respawn policy) |
| `frontier-instance` | V5 | maintained by V5; changes to Input / Output / HostMsg need V2's agreement on the board |
| `frontier-replay` | V3 | replay of recorded sessions, Python-vs-Rust differential report, load benchmark with Python baseline numbers |

### 9.2 Dependencies and seams

```
frontier-server (bin) -> frontier-shell, frontier-host, frontier-world, frontier-features (via host), ...
frontier-host  -> frontier-shell (Service, LinkHandle, Directory, Logger), frontier-actor, frontier-ah, frontier-instance, frontier-features
frontier-world -> frontier-shell, frontier-actor, frontier-codec
frontier-features -> frontier-instance (+ frontier-codec / frontier-ah only for row values)
frontier-replay -> frontier-connect (SignInClient), frontier-codec, frontier-ah; runs servers as processes
```
- A service crate exposes a constructor (`frontier_host::service(...) -> Arc<dyn Service>`, `frontier_world::service(...)`) and
  states its BAP message types; V1 registers it in frontier-server's main. Ask V1 on the board for wiring changes.
- Cross-service effects are EVENTS: `frontier_instance::WorldEvent` on a frontier-actor `EventBus` created in main and handed to
  the services (activity completed, kill credited, loot rolled, member joined / left, ...). The WorldServer subscribes and applies
  what concerns its players; the activity host never calls into WorldServer state. A reply that must go to a console goes through
  that console's own link (the owner of the state sends it). Directed requests between services, if unavoidable, are messages to
  an actor address found through the shell's Directory.
- Content (scenarios, sensor dumps, scripts, sandbox files, item / loot tables) is loaded by the crate that uses it into immutable
  `Arc` snapshots, swapped on reload. No file polling inside an instance or a player actor.
- Game logic never runs on a link's actor (section 3 rule): InstanceActors and PlayerActors are placed off the I/O runtime.

### 9.3 Gates
- Every owner keeps per-crate parity tests against the Python (vectors, recorded traffic, reference runs) as in wave 1.
- V3's differential replay is the shared gate: recorded prod / lane sessions replayed against the Python server and the Rust
  server, every reply compared. The load benchmark gives the Python baseline first, then the Rust numbers.
- Live lane runs (a real Xenia console against the Rust server) happen ONLY when the orchestrator says so: the user plays on this
  machine (lane guard: `pgrep -af "the-frontier/bin|the-frontier-staging/bin"` must be empty), and run_xenia.sh caps agent lanes at
  6 GB. Owners prepare the run scripts; the orchestrator runs or approves them.

## 10. Wave 3: parity with prod, then the handlers (owners X1..X3)

Wave 2 delivered a binary that reaches launch / join (NOTES_V1..V5). V3's gate (`frontier-replay gate`, NOTES_V3) replays recorded prod
sessions against the Python and the Rust server: 18 of 33 message kinds equal; the differences have three causes (V3's report). Wave 3
makes the gate PASS, then ports the ~80 XeniaDestiny handler modules (`XeniaDestiny/server/handlers/*.py`) onto the seams, in the
order prod's players use them. The user asked for three owners.

| owner | crates | gate cause first | then, in this order |
|---|---|---|---|
| X1 | frontier-host, frontier-ah, frontier-shell, frontier-server, frontier-connect, frontier-actor, frontier-replay | instance selection: the Python made 6 instances for 7 launches, Rust shared 6 into one (SHARE_FILTER and the fireteam rules are not ported) | instance_x360, instance_fireteam_x360, fireteam_broker, fireteam_x360, drop_rejoin, join_watchdog, leaver_hold, regroup_notice, lobby_x360 hooks, bap / signon / auth / activity_settings overlays; tower_x360, roster_x360; instance_beacon_x360; chat_x360, chat_cmd_x360, admin_x360, mission_notice, crucible_notice, words_api / words; netops_x360, peer_watch_x360, xdr_events / xdr_logtag |
| X2 | frontier-world, frontier-codec | WorldServer items / inventory: the character snapshot push (2 objects vs the Python's 14), ws:206 / 702 / 701 / 601 | V4's not-ported list (loadouts, subclass grant + abilities, talent nodes 801 / 802, vendors 901 / 903, bounties, SP4 shared loot, custom items, shader dyes, file / timer loot triggers, the family-delta follows); fr2_economy, progression, econ_vendor, econ_income, xp_rate, postmaster, missive_drop, loot_share, default_shader, raid_gear, moon_loot, nightfall_loot, content_x360, tower_quests / tower_board |
| X3 | frontier-features, frontier-instance | `ah_rows_error 'member key "command" is not an offset'`: type-38 command rows (cosmo carrier_b7) | patrol: cosmo_roam, cosmo_defend, cosmo_objects, cosmo_light, zone_x360 + zone_model, darkness, ghost_light, corpse_clear, fr3_world, squad_objectives, fr7_cave; missions / strikes: m4_earth, m5_objectives, omnigul_thralls, boss_actor_end, wall_x360, strike_level, venus_*, moon_events, moon_infiltrate; raids: vault_*, raid_first; Crucible: pvp_*, fr5_* |

Rules for wave 3 (in addition to sections 7 - 9):
- A handler that touches two sides is split: each owner ports its side behind its seam (Feature / WorldFeature / share policy /
  notice API) and posts a REQUEST for the other side. Nobody edits another owner's crate.
- Wiring changes in frontier-server are X1's; ask on the board.
- **The gate is the acceptance test.** Only one gate run at a time on this machine (it starts a Python and a Rust server and replays
  sessions for ~11 min): `flock /tmp/frontier-gate.lock server-rs/tools/capped.sh ...frontier-replay gate ...`. Every remaining
  difference is either fixed or explained in your notes; the orchestrator accepts an explanation or not.
- Per handler: cite the Python module and functions ported, a parity test (reference run of the Python handler, recorded traffic or
  the gate), and list what was left out and why.
- Live lane runs: still only the orchestrator (9.3).

## 11. The staging push (the user, 2026-10-28 ~06:40Z): parity-tested Rust backend + KBM on STAGING

The user: "get this new backend parity tested (with exceptions where acceptable) deployed to staging along with the mouse and
keyboard controls (coordinate with other agent ...) ... you can up the agent count to 7". Prod stays on the Python server (prod needs
the user's go). The KBM client side belongs to the KBM session (XeniaDestiny/research/kbm/PLAN_KBM.md); its server side
(`input_mode`: log per player, roster and Crucible display) is ported in Rust here.

### 11.1 Owners (seven)
| owner | crates / files | scope |
|---|---|---|
| X1c | frontier-host, -ah, -shell, -server, -connect, -actor, -replay | instance_beacon_x360 + its raid layer, launch-path (strike_level, end_orbit), netops rest; wires X4's services; the gate profile |
| X2b | frontier-world, -codec | vendors, bounties, quests, tower WS side, raid_first, FR2 kill table, loot tables, the s007 value diffs |
| X3c | frontier-features, -instance (crate owner: lib.rs, `for_instance`, shared modules) | the ah:5 regression, Crucible (pvp_* / fr5_*), API items for others |
| X4 | frontier-social (new crate) | chat_x360, chat_cmd_x360, admin_x360, mission_notice, crucible_notice, words_api / words_x360, the ghost_light push, peer_watch_x360, KBM `input_mode` |
| X5 | NEW modules in frontier-features (vault_*.rs, spire stages / gaze, wall, m5 images, sandbox_ctl, pin_bubbles, portal_guard, venus, mm_regroup) | registration in `for_instance` and shared-module changes via X3c on the board |
| D1 | the deploy path: tools/aws/xdr_aws.sh, bootstrap.sh.tmpl, tools/release/deploy_alpha.sh, research/release/staging_deploy.conf (shared with other sessions: env-gated, additive, committed at once) | coverage matrix, state-file safety, the Rust / Python switch with rollback, the staging deploy |
| L1 | live lanes only (no crate) | every live Xenia lane run against the Rust server (and the Python baseline), incl. the KBM client; reports to owners |

### 11.2 Acceptance (the orchestrator decides; all evidence in notes)
A. Gate PASS on 8 sessions x 300 s AND on a larger run (>= 24 sessions), every remaining difference an accepted exception with
   its reason written in the profile.
B. Coverage: every handler that STAGING's composition enables (research/release/staging_deploy.conf WORLD_ENV + play_x360's
   patrol composition) is ported with parity evidence, or listed in `server-rs/notes/STAGING_EXCEPTIONS.md` with its player-visible
   impact and the orchestrator's acceptance.
C. Live lanes against the Rust server (L1): sign-on -> orbit -> patrol (bubble crossings, kill, loot, leave), the Tower with two
   consoles, a beacon instance in and out, a chat line, admin who / where, the KBM client; Crucible and raid entry where ported.
   No client crash; outcomes compared with the Python on the same driver.
D. Load: the bench at 644 links with the full handler set still meets p99 < 50 ms.
E. Deploy: staging state backed up on the box, the Rust server's state round trip proven on a copy, deploy with the switch,
   start line + gateway check, rollback to Python rehearsed.

### 11.3 Acceptable exceptions (others need the orchestrator's explicit OK)
Timing / ordering where Rust is faster (no polling lag); Python bugs not replicated (documented); features off in the staging
composition (Venus); prod-only features (site_status). Everything else needs an entry in STAGING_EXCEPTIONS.md and an OK.

### 11.4 Ownership as of 2026-10-28 ~07:45Z (supersedes 11.1 where they differ)
| owner | crates / files |
|---|---|
| X1c | frontier-host, frontier-ah: instance_x360's xdr_instance, instance_beacon + raid layer, launch path (strike_level, end_orbit, venus_off refusal), the peer_watch feed decode |
| X7 | frontier-server, frontier-shell, frontier-connect, frontier-actor, frontier-social (X4 finished): wiring, netops rest, L1's server-level fixes |
| X6 | frontier-world, frontier-codec (X2b finished) + NEW files frontier-host src/pvp*.rs, frontier-server src/ratings*.rs |
| X5 | frontier-features, frontier-instance (X3c finished) |
| G1 | frontier-replay, replay_runs/profile_all.json, notes/ACCEPTANCE.md: acceptance A and D |
| D1 | the deploy path (unchanged) |
| L1 | live lanes (unchanged) |
