# Dedicated server fair play

Use matching `bfe-sim-48` clients and servers. Application protocol 5, the
input tables and the correction format stay the same. The named 2004 and
2005 dedicated server fix changes how actions settle and what each client
receives. Offline play retains its deterministic rules.

Trust the operator and machine running the match. A signed handshake proves
control of a key. Players can create new keys and modify their clients. A
content match checks compatibility. It cannot establish that a client plays
fairly. The host of a community match controls its simulation, evidence and
local scores. Keep those results local. Any future trusted result service
needs a separate allowlist of operators under project control.

## Start with observation

Keep the default view settings for public play. For an isolated trial with
recording disclosed to players, merge these settings into the server's
`config.json` and restart that trial server.

```json
{
  "honorGlobalBans": true,
  "worldSpectators": false,
  "recordPlayers": true,
  "recordReplays": true,
  "manageReplays": true,
  "enforceViewLimits": false,
  "distancePilot": false
}
```

Recording and automatic replay deletion are both opt-in. Leave both off
until the operator has set access and retention expectations. Online
directory use requires the usual [online consent](native-server.md).
A player with a live world spectator view can relay information about both
teams. Leave that view disabled. There is no spectator delay.

## Checks that always run

- Both games limit direct and relayed datagrams before game decoding. The
  budget per source address and port is 32,000 bytes and 120 packets per
  second, with bursts of 8,000 bytes and 30 packets. Five consecutive seconds
  of overages close the session. Review drops alongside path and link quality.
- The binary input allowance is 75 per second with a burst of 360. The
  reliable event lane permits 80 controls per second with a burst of 128.
  Retries of a successful start receive a reply without restarting the player.
  Explicit resync and congestion recovery share a 500 ms cooldown.
- A delayed press starts its normal wait when applied. Client request numbers
  correlate responses. A private per-player draw indexed by server tick and
  channel determines the random spread for that press. Local predicted
  effects may differ from the authoritative result.
- The server sends hero offers only to the eligible player. Public unit
  records retain coarse activity cues and omit precise timers, heat and lock
  details. Repair target information is restricted to the owner. Own
  corrections remain separate. A delta uses a complete acknowledged baseline
  and the permissions for that recipient in each image.

## Read the operator signals

Use the local console or the authenticated loopback admin endpoint.

```sh
bfeserver --admin '{"action":"status"}'
```

| Status field | What to check |
| --- | --- |
| `localStoreOpen` | False means local bans and history are unavailable. Repair the store before relying on them. |
| `reportsReady` | The player writer opened the reports table. A later disk failure can still lose a queued report. Check the server log. |
| `network.listed`, `network.globalBans` | For online games, check listing, `valid`, `ageSeconds`, `expires` and `error`. The directory can succeed while the feed fails. The last verified list works until it expires. After that only local bans apply. |
| `transport.replayRequested`, `transport.replayRecording` | Investigate a requested recording that has stopped. Verify playback after the match. |
| `transport.distantCandidates`, `transport.suppressedUnits` | Counts of candidate and omitted units across recipient updates. A single unit can be counted repeatedly. |
| `players[].fairPlay` | Cumulative decisions sampled from the simulation for the active connection. A missing sample can mean the player has yet to send input. |

Read `accepted`, `rejected`, `future`, `outsideLife`, `presses` and `late`
alongside connection quality. `views` includes held and discrete samples.
`requestedP50Ticks` and `requestedP99Ticks` measure requested ages before
clamping, rounded up at 60 Hz. Bucket 49 includes invalid ages and requests
older than 48 ticks. `limitedViews` and `divergentAim` count disagreements even
in observation mode. `enforcing` indicates whether the extra limits apply.
A counter alone is insufficient evidence for a sanction.

## Private reports

While playing, type `/report` in chat for five players at a time.
Use `/report list 2` for the next page. Select the current connection number
and one reason, for example `/report 17 vision`. Valid reasons are `aim`,
`vision`, `abuse` and `other`. Refresh the list after a reconnect. Names may
repeat. A player who leaves during your connection stays eligible for up
to a minute. The server keeps only the last 64 departures in this battle.
The command and reply stay private to the sender and server.
Reports require `recordPlayers` and a working local writer. Each connection
can submit once every 30 seconds. Each reporter and target pair has at most
one report per battle.

The operator can use menu choices 8 and 9 or the following commands. Substitute
the **report number** returned by the first command for 12.

```sh
bfeserver --admin '{"action":"reports"}'
bfeserver --admin '{"action":"reports","number":12}'
bfeserver --admin '{"action":"resolve-report","number":12,"decision":"inconclusive"}'
```

The list shows the newest 50 open reports. Detail includes verified player
key IDs, battle, server tick, reason, and a replay filename when available.
The writer stores up to about 30 seconds of preceding counter samples at
one-second intervals and tries to add about 10 seconds afterward. Overlapping
reports can share follow-up samples. Disconnects, rotation and disk problems
can shorten the record. The report stores no free text or network address.
These samples cannot reconstruct a player's exact screen.

Review available footage, connection quality, rules and timing before deciding.
`reviewed`, `dismissed` and `inconclusive` close an open report and add an audit
entry. Kicks and bans require separate operator actions. Reports stay on this
server. No automatic sanction or master upload follows.

## Storage and retention

Keep the server state directory private. Report cleanup at startup, insertion
and battle end keeps up to 2,000 reports for at most 30 days as of the last
cleanup. The existing score history and action audit have separate retention.
With `recordReplays` alone, the operator manages recordings manually.

With both recording switches enabled, the recorder uses `server-review` under
the replay directory and restricts Unix permissions to the owner. At match
start it removes expired completed recordings there after 30 days and makes
space within 3 GiB, reserving up to 512 MiB for the new match. Unrelated and
partial files count against the budget and are left in place. A full or
unusable archive can stop recording. A report does not pin a recording.
Full server recordings can reveal more than any player received. Restrict
access during and after the match.

## Qualify each optional policy separately

1. Use stock clients on a private server. Check direct and relay paths,
   variable delay, packet loss, reconnects, death, respawn, first and third
   person, controller input, vehicle transitions and both game families.
   Compare counters with legitimate actions and correction frequency.
2. Trial `enforceViewLimits` first. The server uses recent transport ACK
   timings, accepted current-life command lead and a playout allowance. Lead
   is capped at six ticks and decays. With no fresh measurement the fallback
   RTT is 100 ms. `rewindTicks` is capped at 24 ticks (400 ms) within the
   48-tick history. Invalid views use the current tick. The infantry aim check
   uses the current or matching recent same-life look and the third-person
   camera arc. Inconsistent samples fall back to server aim. Mounted and
   remote control need their own validation. Plausible automated aim remains
   possible.
3. Trial `distancePilot` only on a single qualified 2004 map. It can remove
   unseated non-hero enemy infantry beyond 600 horizontal metres for an
   eligible living infantry viewer. It does not implement line of sight or
   filter every sound, radar, objective or event cue. Check long sightlines,
   map counts, radar, removals, late reveals and re-entry after packet loss.
4. Compare 60 Hz service, high-percentile publish and step times, allocation
   counts and per-player traffic with [host qualification](host-qualification.md).
   Turn off the relevant switch and restart the trial if legitimate actions,
   visibility, recovery or performance regress. Roll back client and server
   builds together for a simulation revision change.

## Repeat the checks

Run `bash build/ci/fair-play.sh` from the checkout on a test machine. It
runs seeded mutation and invariant tests, record readers, receiver and
recovery tests, local socket scenarios and operator checks. The defaults
are one million view-policy cases and 12,000 input steps per game. The 2005
input barrage uses a generated test battle. Set `BFE_CONTENT_DIR` to prepared
2004 content and `BFE_SWBF2_PREPARED` to the prepared 2005 content folder
for the additional checks. Missing content is reported. Run
`build/ci/released-battles.sh BASE_COMMIT` separately for release digest
qualification. No finite test run establishes immunity to cheating.
