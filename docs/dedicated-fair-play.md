# Dedicated server fair play

Use matching `bfe-sim-48` clients and servers. Application protocol 5, the
input tables and the correction format stay the same. Both games change how the dedicated server resolves
actions and what each client receives. Offline play retains its deterministic rules.

Trust the operator and machine running the match. A signed handshake proves
control of a key. Players can create new keys and modify their clients. A
content match checks compatibility. It cannot establish that a client plays
fairly. The host of a community match controls its simulation, evidence and
local scores. Keep those results local. Any future trusted result service
needs a separate allowlist of operators under project control.

## How a ban follows a player

| Scope | Who decides | Where it applies |
| --- | --- | --- |
| Local | The dedicated operator | This server's `operator.sqlite` across restarts |
| Network | An authorized reviewer in that network | Servers enrolled in that group and configured to use it |
| Official | The project moderator or directory host | Online servers using that directory with `honorGlobalBans` enabled |

Every connection proves possession of a player key in the game handshake.
Both games apply the same decision on direct UDP and TURN. A relayed player
still proves their own key. The relay forwards encrypted traffic and a
single relay address can serve many players. The server also checks signed
rendezvous requests before reserving a route. A new signed decision can
disconnect a player already in the match.

A local ban never propagates automatically. To share decisions, enroll
each server's **public** ID separately and grant moderators their own
keys on the directory. See the
[directory operator guide](https://github.com/centrevilletech/battlefront-eternal-master/blob/main/MODERATION.md)
and [review dashboard](https://online.battlefronteternal.com/moderation).
A directory listing alone gives no moderation privileges. Keep separate
identity files on every server. Never send private keys to an administrator.

For a community network named `blue`, merge the following fields into each
enrolled server's `config.json` after reviewing the online notice. Restart
and check that `network.networkBans.valid` and `member` are true on each.

```json
{
  "onlineNoticeAccepted": true,
  "moderationNetwork": "blue",
  "honorGlobalBans": true,
  "banOutagePolicy": "continue"
}
```

The master signs five-minute lists. The server normally refreshes every
two minutes. Allow for that delay after issuing or lifting a suspension.
The server verifies cached bytes on restart and checks the directory key,
scope, server ID, rules and freshness where applicable. A failed refresh
leaves a valid list in force until expiry. Local bans continue independently.

- `continue` is the default. Ordinary matches use whichever valid lists
  remain. If both expire, only local decisions apply.
- `requireFresh` pauses **new** admissions when an enabled list is missing
  or expired, including loss of network membership. Verified matches always
  require a fresh membership list for new admissions.
- An outage alone never ejects connected players. A current ban or a fresh
  list showing a player no longer qualifies can remove them. A disabled
  official feed does not count toward network standing.

## Optional verified matches

Ordinary play requires no BFE account. For a competition on an enrolled
network, add these fields to the configuration above. This example requires
a profile on a verified account at least seven days old with three full days
of good standing. Each minimum accepts 0 to 3650 days.

```json
{
  "verifiedOnly": true,
  "minimumAccountDays": 7,
  "minimumStandingDays": 3,
  "banOutagePolicy": "requireFresh"
}
```

The directory counts age from application and standing from verification
or the end of the last applicable suspension, whichever is later. A lifted
decision, an unrelated network's decision, an accusation or an unusual score
cannot lower standing. The server checks a list of eligible keys hashed for
its own ID, without a directory request for each join. A known key can still
be checked against that list. Verification records human approval of a BFE
profile. It does not establish a unique person or an unmodified game.

### For players

Use your existing multiplayer profile. Run the game executable from a
terminal. Help and ID work locally. Review the online notice in Multiplayer
before any directory operation. Read the optional account notice in help
before adding `--agree`.

```sh
bfe-client --account help
bfe-client --account id
bfe-client --account status
bfe-client --account apply --agree
```

An official reviewer must approve the application. To link another profile
you control, get its public ID with `id`. Run the first command below on
your verified profile and the second on the new profile within ten minutes.
Substitute the full 64-character public IDs. Up to four linked keys share
eligibility and network and official suspensions.

```sh
bfe-client --account offer NEW_PLAYER_ID
bfe-client --account link OWNER_ID --agree
```

You can appeal an active network or official suspension without applying
for an account. Get the 32-character decision ID from `status`, then run
`bfe-client --account appeal DECISION_ID`. Enter one line when prompted.
Omit personal details. Check `status` again for the response. Contact the
server operator for a local decision.

## Moderating a match locally

A local operator can always use the loopback admin endpoint. A trusted player
can also moderate a live match with a **public player ID** listed in the
server's `localModeration.adminKeys`. This gives them three in-match commands.
It gives them no access to the admin endpoint, the server's files, the
directory's moderation roles or permanent bans. Use the full lowercase
64-character ID from the operator's `status` or `bfe-client --account id`.
Check it with the player privately. Keep all private keys on their own hosts.

Here is an example for a server with at least two player slots. Replace
`MODERATOR_PUBLIC_ID` before loading this configuration. Leave the key list
empty and use zero reserved slots to operate without in-game moderators.

```json
{
  "recordPlayers": true,
  "worldSpectators": false,
  "localModeration": {
    "adminKeys": ["MODERATOR_PUBLIC_ID"],
    "reservedAdminSlots": 1,
    "worldSpectatorKeys": [],
    "voteToKick": false,
    "idleKickSeconds": 0,
    "pingLimitMs": 0,
    "filterWords": [],
    "blockedNetworks": []
  }
}
```

| In-game command | Result |
| --- | --- |
| `/players` or `/players 2` | Privately list current names and connection numbers, five at a time. |
| `/mute NUMBER` or `/unmute NUMBER` | Hide or restore this connection's chat for you. |
| `/admin silence NUMBER` or `/admin restore NUMBER` | A listed moderator stops or restores a player's chat for the current connection. Private reports remain available. |
| `/admin kick NUMBER` | A listed moderator disconnects the player. The player may rejoin. |
| `/vote kick NUMBER` | Propose a kick if the operator enabled voting. |
| `/vote yes`, `/vote no` or `/vote` | Vote once or check the active vote privately. |

Commands share the four-line chat limit per five seconds. Private command
text doesn't go to other players. The vote proposal and outcome go to the
whole room. Connection numbers change when players rejoin. Duplicate names
get a suffix and the status view includes the key prefix and connection
number. Always select by number. Similar-looking names remain possible.

Moderators cannot act on themselves or one another. Players cannot vote
against a listed moderator. Administrator actions and vote starts and
outcomes use the operator's `audit` table. They need `recordPlayers` and a
working recorder. A new action cannot proceed if the recorder refuses the
audit event. The write is asynchronous. Check disk failures in the server
log. Treat this table as private.

### Voting and admission

- A kick vote lasts 30 seconds. The original voter counts as a yes.
  Only active, unsilenced players connected for at least one minute when
  it opened can vote. A prefix gets one vote, using the full IPv4 address
  or IPv6 /64. The target's prefix is excluded. A successful vote needs
  75% of eligible prefixes rounded up, with at least three yes votes.
  Leaving cannot reduce the threshold. Reconnecting cannot add a vote.
  The target leaving cancels the vote. There is a five-minute room cooldown.
  This limits coordinated abuse but can also exclude players sharing a router.
- A reserved slot counts toward `maxPlayers`. A local moderator still
  needs to meet every admission rule, including verification and bans.
- Five wrong password attempts in one minute start a 15-second hold for
  that prefix. Trying during the hold cannot prolong it. A correct password
  presented during the hold also gets a refusal. Wait before retrying.
- `blockedNetworks` is an optional local list. Each entry needs `address`,
  `prefix` and `expires`. For example, `{"address":"192.0.2.0","prefix":24,"expires":1900000000}`
  names an IPv4 documentation range and an expiry in Unix seconds.
  Use an aligned network address. A single host uses /32 or /128. Blocks
  apply to the peer address at admission and on a path change, including
  through TURN. A shared address can affect innocent players. Prefer player
  decisions, never enter the relay's address here and keep this list private.

### Chat, spectators and idle slots

- `filterWords` masks matching whole words in names and chat. Supply your
  own words. It handles case, repeated letters, hidden controls and a limited
  set of common substitutions. Test the list in the languages you host.
  It can miss disguised words or mask an innocent one.
- Keep `worldSpectators` off for competitive games. For a trusted broadcaster,
  enable it and explicitly list approved public IDs in `worldSpectatorKeys`.
  An empty array denies all live views. Omitting the list preserves the old
  behavior of allowing anyone with matching content if `worldSpectators` is
  enabled. Moderators have no automatic exception. A live viewer's chat
  reaches only other live viewers. Scoreboard access remains separate. A
  broadcaster with the live feed can still relay information outside BFE.
- Both slot limits default to zero (off). `idleKickSeconds` accepts 60 to
  86,400. Only accepted gameplay activity refreshes it. Empty, unchanged
  commands, chat and keepalives do not. `pingLimitMs` accepts 50 to 5,000.
  A player must be over the limit for 30 consecutive seconds on fresh
  transport measurements. A gap or recovery clears the interval. These
  limits apply to active players. A removal never adds a ban.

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
teams. The live view has no delay. Keep it off or restrict it to approved keys.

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
| `network.listed`, `network.moderation` | Check listing and effective policy separately. Directory registration can succeed during a feed failure. |
| `network.globalBans`, `network.networkBans` | Inspect `valid`, `ageSeconds`, `expires`, `error`, `saved` and `restored`. For a group, also check `member`. |
| `transport.replayRequested`, `transport.replayRecording` | Investigate a requested recording that has stopped. Verify playback after the match. |
| `transport.distantCandidates`, `transport.suppressedUnits` | Counts of candidate and omitted units across recipient updates. A single unit can be counted repeatedly. |
| `players[].fairPlay` | Cumulative decisions sampled from the simulation for the active connection. A missing sample can mean the player has yet to send input. |

`players[].reviewWindow` appears after 30 continuous seconds of simulation
samples. It shows changes in accepted commands, rejected commands, late
presses, view samples, limited views and aim discrepancies. `netKills` uses
the scoreboard's team-kill penalty and can be missing across a roster change.
For each metric with at least eight comparable players, `highCounts` marks
counts of three or more above the upper quartile plus 1.5 times the
interquartile range. This comparison runs only on an operator status request.
It can highlight players with heavy activity or poor links. It does not judge
accuracy or intent and never triggers a sanction. These scores and markers
stay local.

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
entry. Kicks and bans require separate operator actions. A report alone
never starts a sanction.

### Sharing a report with reviewers

Reports stay local by default. An enrolled operator can also set
`"recordPlayers": true` and `"shareReports": true` and disclose the policy
to players. With current membership, the server holds a rolling buffer
of infantry positions, heading and life changes at five samples a second.
Vehicle use, deaths and missing samples can leave gaps. The browser and
the private `/report` response disclose the feature.

Only an explicit command such as `/report 17 vision share` queues the
target's clip. It contains up to 30 seconds before and 10 seconds after
the report, the counter samples, target public ID, category, game, map,
tick, time and server identity. The reporter's key, network addresses,
chat and full replay stay off the upload. A reviewer can refer the case
to official moderators. The directory keeps clips for 30 days.

Check `delivery` in the report detail for `pending`, `sent` with a case
receipt, or `refused`. The delivery worker retries temporary failures with
the same frozen signed content, bound to the original directory, network
and server identity. Changing settings cannot promote a private report.
Reviewers can play or scrub the clip on the dashboard. The full local
recording, if enabled, remains the operator's responsibility.

## Storage and retention

Keep the server state directory private. The server cleans up reports at
startup, insertion, battle end and hourly while the writer runs. It keeps
up to 2,000 reports for at most 30 days as of the last successful cleanup.
The existing score history and action audit have separate retention.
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
are one million view-policy cases and 12,000 input steps per game. Linux CI
uses those counts for the cases that run without game data. The 2005
input barrage uses a generated test battle. Set `BFE_CONTENT_DIR` to prepared
2004 content and `BFE_SWBF2_PREPARED` to the prepared 2005 content folder
for the additional checks, including 36,000 ticks of live play with eleven
reconnects across any round changes. Missing content is reported. Run
`build/ci/released-battles.sh BASE_COMMIT` separately for release digest
qualification. No finite test run establishes immunity to cheating.
