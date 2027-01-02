//! A joined player's own prediction in a 2005 Space battle's hangar, stepped beside the server: the craft on the deck
//! stop his soldier in his prediction as they do on the server (`online::space_hulls`), so walking into one or jumping
//! against it is not snapped back; and a craft the server makes round him on its pad shoves him out of its hull as a
//! push he sees, not a snap.
use super::*;

fn prepared_root() -> std::path::PathBuf {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf()
}

/// The join matrix's script (`join_matrix_case`) for a player at his `frame`th living turn.
fn script(frame: u32, alive: bool) -> (ClientCommand, ClientLook) {
    let press = |action: ClientAction| 1u32 << action as u8;
    let hold = |held: ClientHeld| 1u32 << held as u8;
    let mut command = ClientCommand::default();
    if alive {
        command.held = hold(ClientHeld::Forward);
        if frame % 600 < 120 { command.held |= hold(ClientHeld::Sprint); }
        if (200..260).contains(&(frame % 400)) { command.held |= hold(ClientHeld::Right); }
        // A shot as a real click sends it (`press_fire`): the press and the fire action together.
        if frame.is_multiple_of(15) {
            command.primary_count = 1;
            command.actions |= press(ClientAction::FirePrimary);
        }
        if frame % 240 == 120 { command.actions |= press(ClientAction::Jump); }
        if frame % 900 == 450 || frame % 900 == 500 { command.actions |= press(ClientAction::Crouch); }
    }
    (command, ClientLook { x: if frame.is_multiple_of(3) { 4. } else { 0. }, y: 0. })
}

/// What one player's prediction did: its snaps, the metres it was corrected by at most at once, the ticks he lived.
#[derive(Debug)]
struct Played {
    snaps: u32,
    largest: f64,
    lived: u32,
}

/// `entry` stepped beside the server with its battle run `before` ticks, then two players joined `delay_ms` from
/// it each way, playing the join test's script for `ticks` ticks.
fn play(entry: &str, ai: &str, delay_ms: f64, before: u32, ticks: u32) -> [Played; 2] {
    let root = prepared_root();
    let mut battle = SteppedBattle::start(&root, entry, ai);
    for _ in 0..before {
        battle.step(|_, _| Default::default());
    }
    for id in ["p1", "p2"] {
        battle.join(&root, entry, ai, id, true, true, delay_ms, false);
    }
    let mut frames = [0u32; 2];
    let mut largest = [0f64; 2];
    let mut corrected = [0f64; 2];
    for _ in 0..ticks {
        let alive: [bool; 2] = std::array::from_fn(|i| battle.clients[i].receiver.own.alive);
        battle.step(|i, r| script(frames[i], r.own.alive));
        for (frame, alive) in frames.iter_mut().zip(alive) {
            *frame += u32::from(alive);
        }
        for (i, client) in battle.clients.iter_mut().enumerate() {
            client.sender.preview(&client.receiver);
            client.replay.frame(&client.receiver, &client.sender);
            client.replay.present(1., 1. / 60., &client.sender.history.loose, &client.receiver.own);
            client.receiver.publications.clear();
            largest[i] = largest[i].max(client.replay.correction_metres - corrected[i]);
            corrected[i] = client.replay.correction_metres;
        }
    }
    std::array::from_fn(|i| Played {
        snaps: u32::try_from(battle.clients[i].replay.snaps).unwrap_or(u32::MAX),
        largest: largest[i],
        lived: frames[i],
    })
}

/// Space Hoth with two joined players 150 ms from the server each way, playing the join test's script for 20 s from
/// their hangars: player 2 walks along a parked craft and jumps against it. Neither prediction snaps back (a jolt) and
/// none is corrected by a metre at once. Before the craft were in the soldier's replay, the server stopped player 2 at
/// the craft his prediction walked through, and he was snapped back 2.6 m.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED"]
fn a_joined_players_prediction_meets_the_parked_craft_as_the_server_does() {
    for (i, p) in play("swbf2/spa8:gcw:1flag", "classic", 150., 0, 1200).iter().enumerate() {
        assert!(p.lived > 600, "p{} lived {} of 1200 ticks", i + 1, p.lived);
        assert_eq!(p.snaps, 0, "p{}: snapped {p:?}", i + 1);
        assert!(p.largest < 1., "p{}: corrected {:.2} m at once", i + 1, p.largest);
    }
}

/// Space Tatooine, the players joined 11 s into the battle 100 ms from the server: player 2 walks into a pad's place
/// as its craft comes, and the server (as the game, Classic) makes it round him and shoves him out of the hull, a
/// correction of 4.5 m his prediction could not see coming. It is drawn as a push: no snap. Before, it snapped.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED"]
fn a_craft_made_round_a_player_on_its_pad_shoves_him_out_as_a_push_not_a_snap() {
    let [p1, p2] = play("swbf2/spa9:gcw:1flag", "classic", 100., 660, 600);
    assert!(p2.largest > crate::online::replay::SNAP, "the craft's shove: {p2:?}");
    for (i, p) in [p1, p2].iter().enumerate() {
        assert_eq!(p.snaps, 0, "p{}: snapped {p:?}", i + 1);
    }
}
