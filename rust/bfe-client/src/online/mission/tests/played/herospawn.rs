//! The 2005 spawn page's answers with two players joined to a real server, stepped tick by tick beside the
//! server's own world: each way the server refuses a spawn request, or takes it and then changes it, as each
//! player's page reads it from the records the server sends (his deployment row and class, the hero offers, the
//! classes' room and points), and what the page does then (`app::battle::spawn_answer`): it says why within a
//! bounded time, a hero pick goes back to the last ordinary class, and every player ends up on the field.
use super::*;
use crate::app::battle::spawn_answer::{self, Act, Facts, HeroEnd, SpawnAnswer, Why};
use crate::app::battle::PendingSpawnChoice;
use bfe_server::world_worker::NativeWorldHost;

/// Ticks a page may take to say why a pick was not taken: the reply wait (one second), the hero's grace, the link
/// both ways.
const SAID_WITHIN: u32 = 60 + 15 + 12;
/// Picks are made with at least this many ticks to the player's next wave, so no wave takes him in the middle of a
/// case.
const WAVE_ROOM: u32 = 60 * 9;

/// The player's class (registry id) as his own record names it.
fn class_of(receiver: &Receiver) -> u16 {
    u16::try_from(receiver.own.class).unwrap_or(0)
}

/// Whether the player's next wave is far enough off for a case to play out before it.
fn wave_far(view: &Observation) -> bool {
    view.wave.is_none_or(|due| due >= view.tick + WAVE_ROOM)
}

fn prepared_root() -> std::path::PathBuf {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf()
}

/// A stepped battle of `entry` whose host's Hero page (when `hero_seconds` is set) unlocks each team's hero after
/// that many seconds for its best player, a human before any bot, and never brings a fallen hero back.
fn stepped(root: &std::path::Path, entry: &str, hero_seconds: Option<u32>) -> SteppedBattle {
    let mut query = bfe_server::config::query_for_rotation(entry, "classic").unwrap();
    if let Some(seconds) = hero_seconds {
        query.push_str(&format!("&heroes=1&heroUnlock=1&heroSeconds={seconds}&heroAssign=0&heroReturn=0"));
    }
    let host = NativeWorldHost::load_battle(root, GameFamily::Swbf2, &query, 1, bfe_test_gate::OPEN).unwrap();
    SteppedBattle { host, now: 1000., clients: Vec::new(), taping: Default::default() }
}

/// The battle's registry ids by name: its classes and its posts.
struct Names {
    classes: Vec<(u16, String)>,
    posts: Vec<(u16, String)>,
}

impl Names {
    fn of(host: &NativeWorldHost) -> Self {
        let message = host.registry_message();
        let table = |key: &str| -> Vec<(u16, String)> {
            message["registry"][key].as_array().unwrap_or_else(|| panic!("the registry lists its {key}")).iter()
                .map(|row| (u16::try_from(row[0].as_u64().unwrap()).unwrap(), row[1].as_str().unwrap().to_owned())).collect()
        };
        Self { classes: table("classes"), posts: table("posts") }
    }
    fn class(&self, name: &str) -> u16 {
        self.classes.iter().find(|(_, n)| n == name).unwrap_or_else(|| panic!("class {name}")).0
    }
    fn class_name(&self, id: u16) -> &str {
        self.classes.iter().find(|(i, _)| *i == id).map_or("?", |(_, n)| n.as_str())
    }
    fn post(&self, name: &str) -> u16 {
        self.posts.iter().find(|(_, n)| n == name).unwrap_or_else(|| panic!("post {name}")).0
    }
}

/// One player's spawn page, as the client keeps it: the answer it waits for, and what it said and did.
#[derive(Default)]
struct Page {
    answer: SpawnAnswer,
    /// Each act with its tick and the reason the page gave.
    acts: Vec<(u32, Act, Option<Why>)>,
    /// Each pick sent: its tick and class.
    sent: Vec<(u32, String)>,
}

fn pick(team: u8, class: u16, class_name: &str, post: u16, post_name: &str) -> PendingSpawnChoice {
    PendingSpawnChoice { team, class_idx: 0, post_position: [0.; 3], class_reg_id: class, post_reg_id: post,
        class_name: class_name.to_owned(), post_name: post_name.to_owned() }
}

/// Sends `pick` from a player's page, as SPAWN does (`hero`: the hero's name for a pick of the offered hero).
fn send(client: &mut SteppedClient, page: &mut Page, tick: u32, pick: PendingSpawnChoice, hero: Option<String>) {
    client.sender.request_spawn(&client.receiver, pick.team, usize::from(pick.class_reg_id), usize::from(pick.post_reg_id));
    page.sent.push((tick, pick.class_name.clone()));
    page.answer.asked(pick, hero);
}

/// What a player's page reads of the battle this tick, from his receiver's records only. `class` is the picked
/// class's room and points as his view lists them; `post` whether the picked post is his team's and whether his
/// team holds any (the test reads the server's posts for these: the client takes them from its HUD).
fn facts(receiver: &Receiver, view: &Observation, page: &Page, post: (bool, bool)) -> Facts {
    let me = view.local_character;
    let mut f = Facts {
        alive: receiver.own.alive,
        due: view.wave.filter(|_| view.deploying).map(|due| f64::from(due.saturating_sub(view.tick)) / 60.),
        over: view.score.outcome.is_some(),
        chosen: view.deploying,
        class: me.and_then(|(slot, _)| view.roster.get(slot).copied().flatten()).and_then(|p| p.class),
        ..Facts::default()
    };
    let Some(pick) = page.answer.pick() else { return f };
    if let (true, Some((place, _))) = (page.answer.hero_pick(), me) {
        (f.hero, f.hero_seconds) = spawn_answer::hero_now(&view.hero_offers, &view.roster, place, &pick.class_name, pick.class_reg_id);
    } else {
        let side = usize::from(pick.team == 2);
        if let Some(row) = view.admission.teams[side].classes.iter().position(|c| **c == *pick.class_name) {
            let points = view.local_character.and_then(|(place, _)| view.personal.iter().find(|(slot, _)| *slot == place)).map_or(0, |p| p.1);
            f.class_points = view.specialists[side].get(row).copied().flatten().is_none_or(|s| points >= s.points);
            f.class_open = f.class_points && view.class_room[side].get(row).copied().unwrap_or(true)
                && view.specialists[side].get(row).copied().flatten().is_none_or(|s| s.maximum.is_none_or(|max| s.alive < max));
        }
    }
    f.team_ours = receiver.own.team == 0 || receiver.own.team == pick.team;
    (f.post_ours, f.any_post) = post;
    f
}

/// The server's posts a team may come out of: name, team, standing (posts without a spawn table left out).
fn posts(host: &NativeWorldHost) -> Vec<(String, f64, bool)> {
    host.context.owned(|w| w.probe_posts().into_iter().filter(|p| p.spawn_table == Some(true))
        .map(|p| (p.name, p.team, p.active)).collect()).unwrap()
}

/// The server's open hero offers and heroes taken: (place, class, taken).
fn server_offers(host: &NativeWorldHost) -> Vec<(usize, String, bool)> {
    host.context.owned(|w| {
        let mut out = Vec::new();
        w.hero_offers(&mut out);
        out.into_iter().map(|o| (o.place, o.class, o.taken)).collect()
    }).unwrap()
}

/// One page frame of a player: reads his records, steps his page, and carries out what it does as the client does
/// (a hero pick back to the last ordinary class, the battle's class shown, a lost post's pick sent at his team's
/// nearest post, an unanswered pick sent again).
fn page_frame(client: &mut SteppedClient, page: &mut Page, tick: u32, names: &Names, server_posts: &[(String, f64, bool)], first_class: &str) {
    let Some(view) = client.receiver.mission_view.as_deref() else { return };
    // The hero offered to him, kept by name (and its seconds) after the offer ends.
    let own = view.local_character.and_then(|(place, _)| view.hero_offers.iter().find(|o| o.place == place));
    page.answer.offered(own.map(|o| (o.class.as_str(), o.hero.as_str(), (!o.taken).then_some(o.seconds))));
    let post = page.answer.pick().map_or((true, true), |p| {
        let ours = |name: &str| server_posts.iter().any(|(n, team, active)| n == name && *active && *team == f64::from(p.team));
        (p.post_reg_id == 0 || ours(&p.post_name), server_posts.iter().any(|(n, ..)| ours(n)))
    });
    let f = facts(&client.receiver, view, page, post);
    let held = page.answer.pick().cloned();
    let act = page.answer.frame(f, 1. / 60.);
    if act == Act::Nothing { return; }
    page.acts.push((tick, act.clone(), page.answer.why()));
    match act {
        Act::Nothing => {}
        Act::Resend(again) => send(client, page, tick, again, None),
        Act::FallBack(hero) => {
            let ordinary = page.answer.last_ordinary(hero.team).cloned()
                .unwrap_or_else(|| pick(hero.team, names.class(first_class), first_class, hero.post_reg_id, &hero.post_name));
            page.answer.instead(Some(ordinary.class_name.clone()));
            send(client, page, tick, PendingSpawnChoice { post_reg_id: hero.post_reg_id, post_name: hero.post_name.clone(), ..ordinary }, None);
        }
        Act::Follow(class) => {
            let held = held.expect("a pick to follow");
            page.answer.instead(Some(names.class_name(class).to_owned()));
            page.answer.adopt(PendingSpawnChoice { class_reg_id: class, class_name: names.class_name(class).to_owned(), ..held });
        }
        Act::Repost(lost) => {
            let mine = server_posts.iter().find(|(_, team, active)| *active && *team == f64::from(lost.team)).expect("a post of his team");
            page.answer.instead(Some(mine.0.clone()));
            send(client, page, tick, PendingSpawnChoice { post_reg_id: names.post(&mine.0), post_name: mine.0.clone(), ..lost }, None);
        }
    }
}

/// One tick of the battle and of both players' records (no input of their own: they stand on their pages).
fn tick(battle: &mut SteppedBattle, panels: &mut [Plain]) {
    battle.step(|_, _| (ClientCommand::default(), ClientLook::default()));
    for (client, panel) in battle.clients.iter_mut().zip(panels.iter_mut()) {
        panel.read(&client.receiver);
        client.receiver.observe_mission(&*panel, &client.replay);
        client.receiver.publications.clear();
    }
}

/// The player's place and team once his records name them and his page may take a choice.
fn on_page(client: &SteppedClient) -> Option<(usize, u8)> {
    let view = client.receiver.mission_view.as_deref()?;
    (view.deploy_ready && !client.receiver.own.alive && client.receiver.complete && client.receiver.corrections > 0)
        .then_some(view.local_character?)
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn human_only_heroes_wait_for_the_second_team_and_each_joined_player_sees_only_their_offer() {
    let root = prepared_root();
    let entry = std::env::var("BFE_PLAYED_HERO").unwrap_or("swbf2/kas2:cw:con".into());
    let config = ServerConfig::from_json_value(&serde_json::json!({"modeRules": {
        "heroes": 1, "heroUnlock": 1, "heroSeconds": 1, "heroAssign": 2, "heroHumansOnly": 1, "heroReturn": 0
    }})).unwrap();
    let query = bfe_server::config::query_for_rotation(&entry, "classic").unwrap();
    let query = bfe_server::config::with_ai_settings(&query, &config);
    let host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, &query, 1, bfe_test_gate::OPEN).unwrap();
    let mut battle = SteppedBattle { host, now: 1000., clients: Vec::new(), taping: Default::default() };
    let mut panels = [Plain::default(), Plain::default()];
    let own_offer = |client: &SteppedClient| {
        let view = client.receiver.mission_view.as_deref()?;
        let (place, team) = view.local_character?;
        let offer = view.hero_offers.first()?;
        assert_eq!(view.hero_offers.len(), 1);
        assert_eq!(offer.place, place);
        assert!(!offer.taken && !offer.class.is_empty() && offer.seconds > 0.);
        Some(usize::from(team))
    };
    let mut teams = Vec::new();
    for id in ["first", "second"] {
        let i = battle.join(&root, &entry, "classic", id, false, true, 0., false);
        battle.clients[i].sender.auto_spawn = false;
        let team = (0..600).find_map(|_| {
            tick(&mut battle, &mut panels);
            own_offer(&battle.clients[i])
        }).expect("the joined player's page shows the offer");
        teams.push(team);
        let sides = battle.host.context.owned(|w| w.probe_hero_teams()).unwrap();
        assert!(sides[team].0.is_some());
        if i == 0 {
            assert_eq!(sides[3 - team], (None, None, false), "the other team's bots leave its hero free");
        }
    }
    assert_ne!(teams[0], teams[1]);
    assert_eq!(own_offer(&battle.clients[0]), Some(teams[0]));
    assert!(battle.host.handle_record("second", bfe_sim::wire::revisions::HERO_DECLINE, 1, &serde_json::json!({}), battle.now));
    battle.host.remove_player("first");
    battle.clients.remove(0);
    panels.swap(0, 1);
    for _ in 0..60 {
        tick(&mut battle, &mut panels);
    }
    assert_eq!(battle.host.context.owned(|w| w.probe_hero_teams()).unwrap(), [(None, None, false); 3]);
    assert!(battle.clients[0].receiver.mission_view.as_deref().unwrap().hero_offers.is_empty());
}

/// Two players joined on team 1 of a battle whose hero unlocks after three seconds; each stays on his page. Every
/// way a hero pick is refused, said on the page and taken back to an ordinary class:
/// - the hero offered to his teammate: the teammate's own pick is refused (`HeroEnd::Teammate`);
/// - the offer runs out as he picks it: refused, or taken and then given back as his earlier class (`RanOut`);
/// - his teammate took the hero: refused (`Fielded`).
///
/// Each time the page says why within `SAID_WITHIN` ticks of the pick, sends his last ordinary class, and he stands
/// as it at a wave; the server never fields him as the hero.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_refused_hero_pick_is_said_and_goes_back_to_the_last_ordinary_class_on_both_sides() {
    let root = prepared_root();
    let entry = std::env::var("BFE_PLAYED_HERO").unwrap_or("swbf2/kas2:cw:con".into());
    let mut battle = stepped(&root, &entry, Some(3));
    let names = Names::of(&battle.host);
    battle.join(&root, &entry, "classic", "a", false, false, 40., false);
    battle.join(&root, &entry, "classic", "b", false, false, 40., false);
    // Their pages own every deployment: the client's automatic first spawn stays off.
    for client in &mut battle.clients { client.sender.auto_spawn = false; }
    let mut panels = [Plain::default(), Plain::default()];
    let mut pages = [Page::default(), Page::default()];
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Stage { Teams, Offer, Teammate { x: usize, at: u32 }, RanOut { x: usize }, Taken { x: usize, at: u32 }, Fielded { x: usize, at: u32 }, Done }
    let mut stage = Stage::Teams;
    let (mut hero, mut hero_name) = (String::new(), String::new());
    let mut first_class = String::new();
    // The ticks each player stood as which class, and whether the server ever fielded one of them as the hero.
    let mut stood: [Vec<(u32, String)>; 2] = [Vec::new(), Vec::new()];
    for now in 0..60 * 240 {
        if stage == Stage::Done { break; }
        tick(&mut battle, &mut panels);
        let server_posts = posts(&battle.host);
        let SteppedBattle { host, clients, .. } = &mut battle;
        for (i, client) in clients.iter_mut().enumerate() {
            let stands = names.class_name(class_of(&client.receiver)).to_owned();
            if client.receiver.own.alive && stood[i].last().is_none_or(|(_, c)| *c != stands) {
                stood[i].push((client.receiver.mission_view.as_deref().map_or(0, |v| v.tick), stands));
            }
            if !hero.is_empty() {
                page_frame(client, &mut pages[i], now, &names, &server_posts, &first_class);
            }
        }
        let view = |i: usize| clients[i].receiver.mission_view.as_deref();
        stage = match stage {
            // Both on team 1, each on his page.
            Stage::Teams => {
                // Asked again every half second until the team shows (the first may go before it is taken).
                for client in clients.iter_mut() {
                    if client.receiver.complete && client.receiver.corrections > 0 && client.receiver.own.team != 1 && now % 30 == 0 {
                        let (receiver, sender) = (&client.receiver, &mut client.sender);
                        sender.request_team(receiver, 1);
                    }
                }
                if clients.iter().all(|c| c.receiver.own.team == 1 && on_page(c).is_some()) { Stage::Offer } else { stage }
            }
            // The hero unlocks and is offered to one of them (x); the other (y) picks the hero all the same.
            Stage::Offer => {
                let offered = (0..2).find_map(|i| {
                    let (place, _) = view(i)?.local_character?;
                    view(i)?.hero_offers.iter().find(|o| o.place == place).map(|o| (i, o.class.clone(), o.hero.clone()))
                });
                match offered {
                    Some((x, class, name)) => {
                        (hero, hero_name) = (class, name);
                        first_class = view(x).unwrap().admission.teams[0].classes[0].to_string();
                        let y = 1 - x;
                        let p = pick(1, names.class(&hero), &hero, 0, "");
                        send(&mut clients[y], &mut pages[y], now, p, Some(hero_name.clone()));
                        Stage::Teammate { x, at: now }
                    }
                    None => stage,
                }
            }
            Stage::Teammate { x, at } => {
                let y = 1 - x;
                // Side by side: the server keeps the offer with x and never gives y the hero.
                assert!(server_offers(host).iter().all(|(_, class, taken)| *class != hero || !taken), "tick {now}");
                if clients[y].receiver.own.alive {
                    let said = pages[y].acts.first().expect("the page said why before he stood");
                    assert!(matches!(said.1, Act::FallBack(_)) && said.2 == Some(Why::Hero(HeroEnd::Teammate)), "{:?}", pages[y].acts);
                    assert!(said.0 - at <= SAID_WITHIN, "said after {} ticks", said.0 - at);
                    assert_ne!(names.class_name(class_of(&clients[y].receiver)), hero);
                    Stage::RanOut { x }
                } else {
                    assert!(now - at < 60 * 40, "y stood within a wave or two of his fallback: {:?}", pages[y].acts);
                    stage
                }
            }
            // x picks the hero as his offer's last moment runs out.
            Stage::RanOut { x } => {
                let open = view(x).and_then(|v| v.hero_offers.iter().find(|o| Some(o.place) == v.local_character.map(|l| l.0)).cloned());
                if pages[x].sent.is_empty() {
                    if open.as_ref().is_some_and(|o| o.seconds <= 0.05) {
                        let p = pick(1, names.class(&hero), &hero, 0, "");
                        send(&mut clients[x], &mut pages[x], now, p, Some(hero_name.clone()));
                    }
                    stage
                } else if clients[x].receiver.own.alive {
                    let said = pages[x].acts.iter().find(|a| a.2.is_some()).expect("the page said why before he stood");
                    assert_eq!(said.2, Some(Why::Hero(HeroEnd::RanOut)), "{:?}", pages[x].acts);
                    assert!(matches!(said.1, Act::FallBack(_) | Act::Follow(_)), "{:?}", pages[x].acts);
                    assert!(said.0 - pages[x].sent[0].0 <= SAID_WITHIN + 60, "said after {} ticks", said.0 - pages[x].sent[0].0);
                    assert_ne!(names.class_name(class_of(&clients[x].receiver)), hero);
                    Stage::Taken { x, at: now }
                } else {
                    stage
                }
            }
            // The offer passed on to y (alive now), who takes the hero; x falls and picks the hero all the same.
            Stage::Taken { x, at } => {
                let offer = server_offers(host).into_iter().find(|(_, class, taken)| *class == hero && !taken);
                if let Some((place, ..)) = offer {
                    assert!(host.context.owned(|w| w.accept_hero_offer(place)).unwrap(), "y takes the hero");
                    let falling = &mut clients[x];
                    falling.sender.request_suicide(&falling.receiver);
                    eprintln!("HEROSPAWN ran out | {entry} | player {x} | sent {:?} | acts {:?}", pages[x].sent, pages[x].acts);
                    pages[x] = Page { answer: std::mem::take(&mut pages[x].answer), ..Page::default() };
                    Stage::Fielded { x, at: now }
                } else {
                    assert!(now - at < 60 * 40, "the hero passed on to y: {:?}", server_offers(host));
                    stage
                }
            }
            Stage::Fielded { x, at } => {
                if pages[x].sent.is_empty() {
                    if on_page(&clients[x]).is_some() {
                        let p = pick(1, names.class(&hero), &hero, 0, "");
                        send(&mut clients[x], &mut pages[x], now, p, Some(hero_name.clone()));
                    }
                    stage
                } else if clients[x].receiver.own.alive {
                    let said = pages[x].acts.first().expect("the page said why before he stood");
                    assert!(matches!(said.1, Act::FallBack(_)) && said.2 == Some(Why::Hero(HeroEnd::Fielded)), "{:?}", pages[x].acts);
                    assert!(said.0 - pages[x].sent[0].0 <= SAID_WITHIN);
                    assert_ne!(names.class_name(class_of(&clients[x].receiver)), hero);
                    Stage::Done
                } else {
                    assert!(now - at < 60 * 60, "x stood again: {:?}", pages[x].acts);
                    stage
                }
            }
            Stage::Done => stage,
        };
    }
    for (i, page) in pages.iter().enumerate() {
        eprintln!("HEROSPAWN refused | {} | player {i} | sent {:?} | acts {:?} | note {:?} | stood {:?}", entry, page.sent, page.acts, page.answer.note(), stood[i]);
    }
    assert_eq!(stage, Stage::Done, "{stage:?}");
}

/// Two players, one on each team, each offered his team's hero:
/// - the first picks the hero while his link loses everything for six seconds: nothing answers, so his page goes
///   back to his last ordinary class at the answer's wait (`HeroEnd::NoAnswer`) and sends it; when the link comes
///   back the server takes both picks in order and he stands as the ordinary class, never as the hero;
/// - the second picks the hero (the server takes it), brings his page back (the pick is taken back) and picks an
///   ordinary class: he stands as that class at his wave, and stays no hero for half a minute after (no hero pick is
///   sent again, and the server never fields him as it).
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn an_unanswered_hero_pick_falls_back_and_a_class_change_cancels_a_hero_pick_on_both_sides() {
    let root = prepared_root();
    let entry = std::env::var("BFE_PLAYED_HERO").unwrap_or("swbf2/kas2:cw:con".into());
    let mut battle = stepped(&root, &entry, Some(3));
    let names = Names::of(&battle.host);
    battle.join(&root, &entry, "classic", "a", false, false, 40., false);
    battle.join(&root, &entry, "classic", "b", false, false, 40., false);
    // Their pages own every deployment: the client's automatic first spawn stays off.
    for client in &mut battle.clients { client.sender.auto_spawn = false; }
    let mut panels = [Plain::default(), Plain::default()];
    let mut pages = [Page::default(), Page::default()];
    // Each player: his hero (class, name), his ordinary class, his stage, and the classes he stood as.
    let mut heroes: [Option<(String, String)>; 2] = [None, None];
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Stage { First, Living, Dying, Waiting, Ordinary, Asked(u32), Changed(u32), Standing(u32), Done }
    let mut stages = [Stage::First; 2];
    let mut stood: [Vec<String>; 2] = [Vec::new(), Vec::new()];
    for now in 0..60 * 180 {
        if stages.iter().all(|s| *s == Stage::Done) { break; }
        tick(&mut battle, &mut panels);
        let server_posts = posts(&battle.host);
        let now_ms = battle.now;
        let SteppedBattle { clients, .. } = &mut battle;
        for (i, client) in clients.iter_mut().enumerate() {
            let class = names.class_name(class_of(&client.receiver)).to_owned();
            if client.receiver.own.alive && stood[i].last() != Some(&class) {
                stood[i].push(class.clone());
            }
            let Some(view) = client.receiver.mission_view.as_deref() else { continue };
            let team = client.receiver.own.team;
            let first = view.admission.teams[usize::from(team == 2)].classes.first().cloned().unwrap_or_default();
            if heroes[i].is_some() {
                page_frame(client, &mut pages[i], now, &names, &server_posts, &first);
            }
            let view = client.receiver.mission_view.as_deref().unwrap();
            stages[i] = match stages[i] {
                // A first life and a fall, so his next pick waits for his team's wave (a player who has just joined
                // deploys as soon as he picks).
                Stage::First if on_page(client).is_some() => {
                    let p = pick(team, names.class(&first), &first, 0, "");
                    send(client, &mut pages[i], now, p, None);
                    Stage::Living
                }
                Stage::First => Stage::First,
                Stage::Living if client.receiver.own.alive => {
                    client.sender.request_suicide(&client.receiver);
                    Stage::Dying
                }
                Stage::Living => Stage::Living,
                Stage::Dying if !client.receiver.own.alive => Stage::Waiting,
                Stage::Dying => Stage::Dying,
                // His own offer shows, his next wave well off. The first picks the hero as everything his link
                // carries is lost for six seconds; the second first picks his team's second class (so his page
                // has an ordinary pick to go back to, as a player who played a life has), then the hero.
                Stage::Waiting => match (on_page(client), view.local_character.and_then(|(place, _)| view.hero_offers.iter().find(|o| o.place == place).cloned())) {
                    (Some(_), Some(offer)) if wave_far(view) => {
                        heroes[i] = Some((offer.class.clone(), offer.hero.clone()));
                        if i == 0 {
                            client.burst = Some((now_ms, now_ms + 6000.));
                            send(client, &mut pages[i], now, pick(team, names.class(&offer.class), &offer.class, 0, ""), Some(offer.hero));
                            Stage::Asked(now)
                        } else {
                            let second = view.admission.teams[usize::from(team == 2)].classes[1].clone();
                            let p = pick(team, names.class(&second), &second, 0, "");
                            send(client, &mut pages[i], now, p, None);
                            Stage::Ordinary
                        }
                    }
                    _ => Stage::Waiting,
                },
                Stage::Ordinary => {
                    let (class, name) = heroes[i].clone().unwrap();
                    send(client, &mut pages[i], now, pick(team, names.class(&class), &class, 0, ""), Some(name));
                    Stage::Asked(now)
                }
                Stage::Asked(at) if i == 0 => {
                    if client.receiver.own.alive {
                        let said = pages[i].acts.first().expect("the page said why before he stood");
                        assert!(matches!(said.1, Act::FallBack(_)) && said.2 == Some(Why::Hero(HeroEnd::NoAnswer)), "{:?}", pages[i].acts);
                        let waited = f64::from(said.0 - at) / 60.;
                        assert!((spawn_answer::ANSWER_WAIT - 0.1..spawn_answer::ANSWER_WAIT + 0.6).contains(&waited), "said after {waited} s");
                        Stage::Standing(now)
                    } else {
                        assert!(now - at < 60 * 40, "{:?}", pages[i].acts);
                        Stage::Asked(at)
                    }
                }
                // The server took the hero pick: the page brings itself back (the pick taken back) and he picks his
                // team's first class.
                Stage::Asked(at) => {
                    let (class, _) = heroes[i].clone().unwrap();
                    if view.deploying && view.local_character.and_then(|(slot, _)| view.roster.get(slot).copied().flatten()).and_then(|p| p.class) == Some(names.class(&class)) {
                        let (receiver, sender) = (&client.receiver, &mut client.sender);
                        sender.request_cancel(receiver);
                        send(client, &mut pages[i], now, pick(team, names.class(&first), &first, 0, ""), None);
                        Stage::Changed(now)
                    } else {
                        assert!(now - at < 60 * 5, "the server took the hero pick: {:?}", pages[i].acts);
                        Stage::Asked(at)
                    }
                }
                Stage::Changed(at) => {
                    if client.receiver.own.alive {
                        assert_eq!(class_of(&client.receiver), names.class(&first), "he stands as the class he changed to");
                        Stage::Standing(now)
                    } else {
                        assert!(now - at < 60 * 40, "{:?}", pages[i].acts);
                        Stage::Changed(at)
                    }
                }
                // Half a minute on the field: never the hero, and no hero pick sent again.
                Stage::Standing(at) if now - at >= 60 * 30 => Stage::Done,
                Stage::Standing(at) => {
                    let (class, _) = heroes[i].clone().unwrap();
                    assert_ne!(names.class_name(class_of(&client.receiver)), class, "player {i} became the hero");
                    Stage::Standing(at)
                }
                Stage::Done => Stage::Done,
            };
        }
    }
    for (i, page) in pages.iter().enumerate() {
        eprintln!("HEROSPAWN change | {entry} | player {i} | sent {:?} | acts {:?} | note {:?} | stood {:?}", page.sent, page.acts, page.answer.note(), stood[i]);
    }
    assert_eq!(stages, [Stage::Done; 2]);
    for (i, page) in pages.iter().enumerate() {
        let (hero, _) = heroes[i].clone().unwrap();
        let heroes_sent = page.sent.iter().filter(|(_, class)| *class == hero).count();
        assert_eq!(heroes_sent, 1, "player {i} asked for the hero once: {:?}", page.sent);
        assert!(stood[i].iter().all(|class| *class != hero), "player {i} stood as {:?}", stood[i]);
    }
}

/// Two players on a battle whose classes need points (Tatooine's Mos Eisley, Galactic Civil War):
/// - the first picks a class he has no points for: the server refuses it, his page says so a moment later and
///   sends nothing more; he picks his team's first class and stands as it;
/// - the second, chosen at his team's post, picks another class at a post the enemy holds (his post lost while on
///   the page, as the server sees it): the server refuses it and keeps his earlier pick, his page says the post was
///   lost and sends the pick again at his team's post, and he stands as the class he picked.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_class_without_points_and_a_lost_post_are_said_and_answered_on_both_sides() {
    let root = prepared_root();
    let entry = std::env::var("BFE_PLAYED_POINTS").unwrap_or("swbf2/tat2:gcw:con".into());
    let mut battle = stepped(&root, &entry, None);
    let names = Names::of(&battle.host);
    battle.join(&root, &entry, "classic", "a", false, true, 40., false);
    battle.join(&root, &entry, "classic", "b", false, true, 40., false);
    for client in &mut battle.clients { client.sender.auto_spawn = false; }
    let mut panels = [Plain::default(), Plain::default()];
    let mut pages = [Page::default(), Page::default()];
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Stage { First, Living, Dying, Waiting, Asked(u32), Kept(u32), Moved(u32), Standing, }
    // The second plays a first life and falls, so his next pick waits for his team's wave (a player who has just
    // joined deploys as soon as he picks).
    let mut stages = [Stage::Waiting, Stage::First];
    let mut wanted: [Option<String>; 2] = [None, None];
    for now in 0..60 * 120 {
        if stages.iter().all(|s| *s == Stage::Standing) { break; }
        tick(&mut battle, &mut panels);
        let server_posts = posts(&battle.host);
        let SteppedBattle { clients, .. } = &mut battle;
        for (i, client) in clients.iter_mut().enumerate() {
            let Some(view) = client.receiver.mission_view.as_deref() else { continue };
            let team = client.receiver.own.team;
            let classes = view.admission.teams[usize::from(team == 2)].classes.clone();
            page_frame(client, &mut pages[i], now, &names, &server_posts, &classes[0]);
            let own_post = server_posts.iter().find(|(_, t, active)| *active && *t == f64::from(team)).map(|p| p.0.clone());
            let enemy_post = server_posts.iter().find(|(_, t, active)| *active && *t == f64::from(3 - team)).map(|p| p.0.clone());
            stages[i] = match stages[i] {
                Stage::First if on_page(client).is_some() => {
                    send(client, &mut pages[i], now, pick(team, names.class(&classes[0]), &classes[0], 0, ""), None);
                    Stage::Living
                }
                Stage::First => Stage::First,
                Stage::Living if client.receiver.own.alive => {
                    client.sender.request_suicide(&client.receiver);
                    pages[i] = Page::default();
                    Stage::Dying
                }
                Stage::Living => Stage::Living,
                Stage::Dying if !client.receiver.own.alive => Stage::Waiting,
                Stage::Dying => Stage::Dying,
                Stage::Waiting if on_page(client).is_some() && client.receiver.mission_view.as_deref().is_some_and(wave_far) => {
                    let locked = (0..classes.len()).find(|&row| {
                        client.receiver.mission_view.as_deref().unwrap().specialists[usize::from(team == 2)].get(row).copied().flatten().is_some_and(|s| s.points > 0)
                    });
                    if i == 0 {
                        let row = locked.expect("a class that needs points");
                        send(client, &mut pages[i], now, pick(team, names.class(&classes[row]), &classes[row], 0, ""), None);
                        Stage::Asked(now)
                    } else {
                        let own = own_post.expect("a post of his team");
                        send(client, &mut pages[i], now, pick(team, names.class(&classes[0]), &classes[0], names.post(&own), &own), None);
                        Stage::Kept(now)
                    }
                }
                Stage::Waiting => Stage::Waiting,
                // The class he has no points for: said, nothing sent again; he picks his team's first class.
                Stage::Asked(at) if now - at > SAID_WITHIN => {
                    assert_eq!(pages[i].answer.why(), Some(Why::Points), "{:?}", pages[i].acts);
                    assert_eq!(pages[i].sent.len(), 1, "nothing sent again for a class he cannot take");
                    assert!(!client.receiver.mission_view.as_deref().unwrap().deploying, "the server holds no pick of his");
                    wanted[i] = Some(classes[0].to_string());
                    send(client, &mut pages[i], now, pick(team, names.class(&classes[0]), &classes[0], 0, ""), None);
                    Stage::Moved(now)
                }
                Stage::Asked(at) => Stage::Asked(at),
                // Chosen at his post: then another class at the enemy's post.
                Stage::Kept(at) if client.receiver.mission_view.as_deref().unwrap().deploying => {
                    let enemy = enemy_post.clone().expect("a post of the enemy");
                    wanted[i] = Some(classes[1].to_string());
                    send(client, &mut pages[i], now, pick(team, names.class(&classes[1]), &classes[1], names.post(&enemy), &enemy), None);
                    let _ = at;
                    Stage::Moved(now)
                }
                Stage::Kept(at) => { assert!(now - at < 60 * 5, "chosen"); Stage::Kept(at) }
                Stage::Moved(at) => {
                    if client.receiver.own.alive {
                        assert_eq!(names.class_name(class_of(&client.receiver)), wanted[i].as_deref().unwrap(), "{:?}", pages[i].acts);
                        if i == 1 {
                            let said = pages[i].acts.first().expect("the page said the post was lost");
                            assert!(matches!(said.1, Act::Repost(_)) && said.2 == Some(Why::PostLost), "{:?}", pages[i].acts);
                            assert!(said.0 - at <= SAID_WITHIN);
                        }
                        Stage::Standing
                    } else {
                        assert!(now - at < 60 * 40, "{:?}", pages[i].acts);
                        Stage::Moved(at)
                    }
                }
                Stage::Standing => Stage::Standing,
            };
        }
    }
    for (i, page) in pages.iter().enumerate() {
        eprintln!("HEROSPAWN points/post | {entry} | player {i} | sent {:?} | acts {:?} | note {:?}", page.sent, page.acts, page.answer.note());
    }
    assert_eq!(stages, [Stage::Standing; 2]);
}
