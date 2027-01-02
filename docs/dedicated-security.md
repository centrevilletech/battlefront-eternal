# Dedicated multiplayer security review

12 December 2026 · BFE-UDP/1 · application protocol 5 · `bfe-sim-48`

This engineering review covers both games on a dedicated BFE server. It
traces a player from the directory or a direct connection through the same
game port and into the simulation. It covers moderation from the game
server's point of view. It provides no certification of a community host,
a client executable, an external relay deployment or the underlying
cryptographic constructions. The older [BFU1 review](native-udp-security-review.md)
describes a retired protocol.

## Trust boundaries

| Component | Authority | What a participant can still do |
| --- | --- | --- |
| Player | Holds a profile key and chooses commands | Modify software, create another profile, automate plausible input, inspect everything received |
| Dedicated host | Admits peers, runs the world and produces local evidence and scores | A dishonest operator can change the world, forge its own account of events or disclose private data |
| Directory | Associates server IDs with listings, signs lists and authorizes scoped reviewers | A compromised signer can affect every subscriber that trusts it |
| TURN | Routes encrypted game traffic | See network metadata, delay or lose traffic. The player proves their identity to the game server on this path too |
| Local moderator | Acts on a particular game connection | Silence or disconnect an ordinary player on that server. A local role grants no directory permissions |
| Directory reviewer | Acts in a granted scope with an individual signing key | An incorrect decision can affect other hosts. Log, review and allow appeals |

A host launched from a player's machine has the same authority as a
standalone host. Scores remain local. A service accepting competitive
results would need its own explicit trust policy for the hosts producing
them. A directory listing alone provides no such guarantee.

## What the code checks

1. **Transport.** [The handshake](../rust/bfe-transport/src/handshake.rs)
   binds both identity proofs to the transcript. A client needs an expected
   server identity from a trusted listing or join source. The
   [server](../rust/bfe-transport/src/server.rs) bounds handshakes and sessions.
   The [connection](../rust/bfe-transport/src/connection.rs) authenticates
   packets, tracks replay state and manages delivery across lanes. The
   [generated contract](network-contract.md) defines the fields accepted
   above that boundary.
2. **Admission.** [Game port](../rust/bfe-server/src/udp_server.rs) checks
   limit both direct packets and game datagrams delivered by TURN. The peer
   key comes from the handshake. The name, content label and version are
   untrusted claims. A matching manifest permits compatible play. It cannot
   establish the integrity of running software. Signed rendezvous requests
   also pass a policy check before a relay allocation.
3. **Command processing.** [Sessions](../rust/bfe-server/src/game_session.rs)
   limit command rates, retries and chat. [World input](../rust/bfe-server/src/world_worker.rs)
   decodes per-game commands. The simulation evaluates them against the
   server's tick, player lifetime, ownership and state. The
   [view policy](../rust/sim/src/players/fair_play.rs) uses transport samples.
   It can report disagreements before enforcement is enabled. Dedicated
   random draws depend on private per-player entropy. Keep any recordings
   and material needed to reconstruct a battle with the operator.
4. **Disclosure.** [Publication](../rust/sim/src/wire/publisher.rs) and
   [audience selection](../rust/sim/src/wire/audience.rs) limit private state
   per recipient. Previously disclosed data cannot be recalled. The optional
   distance trial applies only to qualifying 2004 infantry. Sound, radar,
   objectives, events and long sightlines can reveal information. Restrict
   live world spectators to trusted IDs or disable them.
5. **Enforcement.** [List verification](../rust/bfe-server/src/bans.rs)
   checks signed bytes, scope, policy, validity and disk cache before use.
   [Online refresh](../rust/bfe-server/src/online_server.rs) can remove an
   already connected player. Separate [local roles and voting](../rust/bfe-server/src/local_moderation/mod.rs)
   cannot create shared sanctions. The directory host controls enrollment
   and grants. Keep the initial HTTPS connection, pinned key, state files,
   admin interface and system clock under operator control.
6. **Review.** A player can [report](../rust/bfe-server/src/review.rs) a
   specific connection privately. Sharing needs the player's explicit command
   and the enrolled operator's configuration. The
   [delivery worker](../rust/bfe-server/src/delivery.rs) signs scoped evidence.
   A signature attributes the submission to an operator. Review its content
   and context independently. Automatic sanctions based on reports or
   statistical differences would give too much weight to noisy evidence.

## Reproducing the checks

Use [the fair-play guide](dedicated-fair-play.md#repeat-the-checks) for
commands, content requirements and operator qualification. The suite includes
[transport interoperability](../rust/bfe-transport/tests/interop.rs),
[admission cases](../rust/bfe-server/src/admission_corpus.rs),
[packet budgets](../rust/bfe-server/tests/inbound_limit.rs),
[generated player inputs](../rust/bfe-server/tests/server_suite/received_input.rs),
[local moderation](../rust/bfe-server/tests/local_moderation.rs) and
[report privacy](../rust/bfe-server/tests/player_reports.rs). The
[cross-service fixture](../rust/bfe-server/tests/common/moderation.rs)
uses a disposable directory and local TURN fixture. See the
[directory operator guide](https://github.com/centrevilletech/battlefront-eternal-master/blob/main/MODERATION.md)
for that separate run.

Repeat the relevant checks when the handshake, identity derivation, wire
format, replay handling, eligibility or disclosure rules change. Match the
[host qualification](host-qualification.md) to the machine and network
being offered. Local generated inputs and loopback tests cannot measure
internet-scale overload, real-player false positives or every network path.
Use [private security reporting](../SECURITY.md) for suspected defects.
