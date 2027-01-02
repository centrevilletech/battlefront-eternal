//! The 2005 game's boards in the page looks (`battle-stats.slint`): where each part stands,
//! what it shows, and where the keyboard and pad find it.

use super::{
    battle::BattleController,
    slint_models::sync_rows,
    slint_ui::{
        BattleModel, BattleStatLineModel, BoardPlan, GameUi, Stats2Column, Stats2Model, Stats2Rect,
        Stats2Row, Stats2Team,
    },
};
use bfe_render::hud_model2::message::uppercase;
use bfe_battle_ui::scoreboard::{BoardPage, BoardState, ScoreboardHitTarget, ScoreboardPort, SortMode};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{io::Read, rc::Rc};

/// The 2005 board's own pictures and words, read from the game's prepared files when its
/// battle is admitted.
#[derive(Clone, Default)]
pub(in crate::app) struct BoardArt {
    /// The column pictures: points, kills, deaths, flags.
    pub icons: [slint::Image; 4],
    /// The teams' emblems, by the picture name the mission gives each team.
    pub emblems: std::collections::HashMap<String, slint::Image>,
    pub words: std::collections::HashMap<&'static str, String>,
}

/// The board's words: the game's text key and the English it stands for.
const WORDS: [(&str, &str); 12] = [
    ("ifs.stats.teamstatstitle", "Team Stats"),
    ("ifs.Stats.personalstatstitle", "Personal Stats"),
    ("game.pause.playerlist", "Player List"),
    ("ifs.stats.awards", "Awards"),
    ("ifs.stats.medals", "Medals"),
    ("ifs.MPLobby.name_header", "Name"),
    ("ifs.MPLobby.team_header", "Team"),
    ("ifs.Stats.kills", "Kills"),
    ("ifs.MPLobby.ping_header", "Ping"),
    ("ifs.stats.done", "Done"),
    ("common.back", "Back"),
    ("ifs.stats.points", "Points"),
];

/// The 2005 medals' names: the game's text key and its English.
const MEDAL_WORDS: [(&str, &str); 9] = [
    ("game.awards.medal.gunslinger", "Gunslinger"),
    ("game.awards.medal.frenzy", "Frenzy"),
    ("game.awards.medal.demolition", "Demolition"),
    ("game.awards.medal.technician", "Technician"),
    ("game.awards.medal.marksman", "Marksman"),
    ("game.awards.medal.regulator", "Regulator"),
    ("game.awards.medal.endurance", "Endurance"),
    ("game.awards.medal.guardian", "Guardian"),
    ("game.awards.medal.warhero", "War Hero"),
];

/// A medal's English name by its name in the game's medal list.
fn medal_word(name: &str) -> &'static str {
    MEDAL_WORDS
        .iter()
        .find(|(key, _)| key.strip_prefix("game.awards.medal.") == Some(name))
        .map_or("", |(_, english)| english)
}

impl BoardArt {
    pub(in crate::app) fn load(catalog: &bfe_render::hud_model2::catalog::Catalog) -> Self {
        let image = |name: &str| {
            catalog
                .textures
                .get(name)
                .and_then(|path| slint::Image::load_from_path(path).ok())
        };
        let icons = ["points", "stats_kills", "stats_deaths", "stats_flags"]
            .map(|name| image(name).unwrap_or_default());
        let mut board = Self { icons, ..Default::default() };
        board.refresh_words(catalog);
        board
    }

    pub(in crate::app) fn refresh_words(&mut self, catalog: &bfe_render::hud_model2::catalog::Catalog) {
        self.words = WORDS
            .iter()
            .map(|&(key, english)| {
                let word = if key == "ifs.MPLobby.name_header" {
                    super::text_language::table_words(catalog, key)
                        .map_or_else(|| super::text_language::caption_in("PLAYER", "NAME"), str::to_owned)
                } else {
                    catalog.localized(key).unwrap_or_else(|| super::text_language::caption(english)).to_owned()
                };
                (key, word)
            })
            .chain(
                bfe_battle_ui::scoreboard::PERSONAL
                    .iter()
                    .chain(bfe_battle_ui::scoreboard::PERSONAL_2005.iter())
                    .chain(MEDAL_WORDS.iter())
                    .chain(bfe_battle_ui::scoreboard::AWARDS.iter())
                    .map(|&(key, english)| {
                        (key, catalog.localized(key).unwrap_or_else(|| super::text_language::caption(english)).to_owned())
                    }),
            )
            .collect();
    }

    /// Read the emblem the mission names for a team, once.
    pub(in crate::app) fn admit_emblem(
        &mut self,
        name: &str,
        catalog: &bfe_render::hud_model2::catalog::Catalog,
    ) {
        if name.is_empty() || self.emblems.contains_key(name) {
            return;
        }
        // An unreadable picture is remembered as none, so it is not read again every frame.
        let emblem = catalog
            .textures
            .get(name)
            .and_then(|path| {
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .and_then(|file| file.take((1 << 20) + 1).read_to_end(&mut bytes))
                    .ok()?;
                let picture = bfe_render::texture_image::decode_png(&bytes, 1024).ok()?;
                Some(drawn_large(&picture.rgba, picture.width, picture.height))
            })
            .unwrap_or_default();
        self.emblems.insert(name.to_owned(), emblem);
    }

    fn word(&self, key: &str, english: &str) -> SharedString {
        let word = self.words.get(key).map_or_else(|| super::text_language::caption(english), String::as_str);
        uppercase(word).into()
    }
}

/// The side of an emblem as the board holds it, in pixels.
const EMBLEM: u32 = 256;

/// A team's small emblem drawn large for the list behind it: white, its coverage taken
/// between the picture's pixels and its edge kept crisp. The screen colours it by the team.
fn drawn_large(rgba: &[u8], width: u32, height: u32) -> slint::Image {
    if width == 0 || height == 0 || rgba.len() < width as usize * height as usize * 4 {
        return slint::Image::default();
    }
    let mut out = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(EMBLEM, EMBLEM);
    // The two source pixels around an output pixel's centre and how far it lies between them.
    let around = |at: u32, size: u32| {
        let place = ((at as f32 + 0.5) * size as f32 / EMBLEM as f32 - 0.5).clamp(0., (size - 1) as f32);
        let low = place as u32;
        (low, (low + 1).min(size - 1), place - low as f32)
    };
    let cover = |x: u32, y: u32| f32::from(rgba[(y as usize * width as usize + x as usize) * 4 + 3]) / 255.;
    for (index, pixel) in out.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (index as u32 % EMBLEM, index as u32 / EMBLEM);
        let (left, right, across) = around(x, width);
        let (top, bottom, down) = around(y, height);
        let upper = cover(left, top) + (cover(right, top) - cover(left, top)) * across;
        let lower = cover(left, bottom) + (cover(right, bottom) - cover(left, bottom)) * across;
        let alpha = ((upper + (lower - upper) * down - 0.3) / 0.4).clamp(0., 1.);
        let smooth = alpha * alpha * (3. - 2. * alpha);
        *pixel = slint::Rgba8Pixel {
            r: 255,
            g: 255,
            b: 255,
            a: (smooth * 255.).round() as u8,
        };
    }
    slint::Image::from_rgba8(out)
}

/// The lists the 2005 screen repeats over, kept for the window's life.
#[derive(Default)]
pub(super) struct Stats2Lists {
    team1: Rc<VecModel<Stats2Row>>,
    team2: Rc<VecModel<Stats2Row>>,
    players: Rc<VecModel<Stats2Row>>,
    awards_left: Rc<VecModel<BattleStatLineModel>>,
    awards_right: Rc<VecModel<BattleStatLineModel>>,
    medals: Rc<VecModel<BattleStatLineModel>>,
}

impl Stats2Lists {
    pub(super) fn bind(&self, root: &GameUi) {
        let model = root.global::<Stats2Model>();
        model.set_team1_rows(ModelRc::from(self.team1.clone()));
        model.set_team2_rows(ModelRc::from(self.team2.clone()));
        model.set_player_rows(ModelRc::from(self.players.clone()));
        model.set_awards_left(ModelRc::from(self.awards_left.clone()));
        model.set_awards_right(ModelRc::from(self.awards_right.clone()));
        model.set_medal_lines(ModelRc::from(self.medals.clone()));
    }
}

/// A rectangle `[x, y, w, h]` in window pixels.
pub(super) type Area = [f64; 4];

/// Half the room the board's centred title may take: the chat band stops this far left of the
/// middle (the title is at most 50 px letters, a few of them).
const CHAT_TITLE_HALF: f64 = 160.;

/// The band the shared chat box keeps to while this 2005 board is up, in logical pixels.
pub(super) fn chat_band(battle: &BattleController) -> Area {
    plan_for(battle).chat
}

/// Where every part of the 2005 board stands in a window `w` by `h`. The screen draws from it
/// and the keyboard and pad hit it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Plan {
    pub tabs: Area,
    pub teams: [Area; 2],
    pub awards: Area,
    pub subject: Area,
    pub sheet: Area,
    pub medals: Area,
    pub players: Area,
    pub left_foot: Area,
    pub mid_foot: Area,
    pub right_foot: Area,
    /// Where the shared chat box covers none of the board on any page: the strip above the page
    /// tabs, from the left edge to short of the centred title.
    pub chat: Area,
    pub head_h: f64,
    pub bar_y: f64,
    pub bar_h: f64,
    pub row_y: f64,
    pub row_h: f64,
    pub pitch: f64,
    pub up: Area,
    pub down: Area,
    /// A team list's columns `[x, w]` from the list's left: name, ping, points, kills,
    /// deaths, flags.
    pub columns: [[f64; 2]; 6],
    pub award_y: f64,
    pub award_pitch: f64,
    pub p_row_y: f64,
    pub p_up: Area,
    pub p_down: Area,
    /// The player list's columns: name, team, kills, ping.
    pub p_columns: [[f64; 2]; 4],
    /// Rows a team list and the player list show.
    pub shown: usize,
    pub player_shown: usize,
}

impl Plan {
    /// The plan in a window `w` by `h`.
    pub(super) fn new(w: f64, h: f64, ping: bool) -> Self {
        let (vw, vh) = (w / 100., h / 100.);
        let edge = 3. * vw;
        let gap = 1.2 * vh;
        let tabs = [edge, 12.2 * vh, w - 2. * edge, 49.];
        let top = tabs[1] + tabs[3] + 1.6 * vh;
        let foot_h = (5. * vh).clamp(34., 48.);
        let foot_y = 97. * vh - foot_h;
        let bottom = foot_y - gap;
        let wide = w - 2. * edge;

        let bar_h = (3.8 * vh).clamp(30., 40.);
        let award_pitch = (3.0 * vh).clamp(20., 32.);
        let awards_h = bar_h + 4. * award_pitch + 1.4 * vh;
        let team_h = (bottom - top - gap - awards_h).max(0.);
        let team_gap = 1.6 * vw;
        let team_w = (wide - team_gap) / 2.;
        let head_h = (4.2 * vh).clamp(26., 42.);
        let bar_y = head_h + 0.9 * vh;
        let row_h = (3.4 * vh).clamp(24., 38.);
        let pitch = row_h + 2.;
        let row_y = bar_y + bar_h + 2. + 0.4 * vh;
        let arrow_h = (row_h * 0.6).max(10.);
        let fit = |space: f64| (space / pitch).floor().max(1.) as usize;
        let shown = fit(team_h - arrow_h - 3. - row_y);

        let inner_left = 1.1 * vw + 2.;
        let inner_right = team_w - inner_left;
        let number = (team_w * 0.11).clamp(34., 90.);
        let ping_w = if ping {
            (team_w * 0.13).clamp(56., 96.)
        } else {
            0.
        };
        let flags = inner_right - number;
        let deaths = flags - number;
        let kills = deaths - number;
        let points = kills - number;
        let ping_x = points - ping_w;
        let columns = [
            [inner_left, (ping_x - inner_left - 4.).max(0.)],
            [ping_x, ping_w],
            [points, number],
            [kills, number],
            [deaths, number],
            [flags, number],
        ];

        let subject_h = (11. * vh).clamp(66., 120.);
        let sheet_y = top + subject_h + gap;
        let sheet_h = ((bottom - sheet_y - gap) * 0.72).max(0.);

        let players_h = (bottom - top).max(0.);
        let p_row_y = bar_h + 2. + 0.4 * vh;
        let player_shown = fit(players_h - arrow_h - 3. - p_row_y);
        let p_left = 1.1 * vw + 2.;
        let p_columns = [
            [p_left, 0.54 * wide - p_left - 4.],
            [0.54 * wide, 0.2 * wide],
            [0.74 * wide, 0.1 * wide],
            [0.84 * wide, 0.13 * wide],
        ];

        let left_w = (14. * vw).clamp(130., 220.);
        let side_w = (20. * vw).clamp(190., 320.);
        let arrow = |centre: f64, y: f64| [centre - 20., y, 40., arrow_h];
        Self {
            tabs,
            teams: [
                [edge, top, team_w, team_h],
                [edge + team_w + team_gap, top, team_w, team_h],
            ],
            awards: [edge, top + team_h + gap, wide, awards_h],
            subject: [edge, top, wide, subject_h],
            sheet: [edge, sheet_y, wide, sheet_h],
            medals: [
                edge,
                sheet_y + sheet_h + gap,
                wide,
                (bottom - sheet_y - sheet_h - gap).max(0.),
            ],
            players: [edge, top, wide, players_h],
            left_foot: [edge, foot_y, left_w, foot_h],
            mid_foot: [(w - side_w) / 2., foot_y, side_w, foot_h],
            right_foot: [w - edge - side_w, foot_y, side_w, foot_h],
            chat: [
                edge,
                0.3 * vh,
                (w / 2. - CHAT_TITLE_HALF.max(0.12 * w) - edge).max(1.),
                tabs[1] - 0.6 * vh,
            ],
            head_h,
            bar_y,
            bar_h,
            row_y,
            row_h,
            pitch,
            up: arrow(team_w / 2., (head_h - arrow_h) / 2.),
            down: arrow(team_w / 2., team_h - arrow_h - 2.),
            columns,
            award_y: bar_h + 0.6 * vh,
            award_pitch,
            p_row_y,
            p_up: arrow(wide - 28., (bar_h - arrow_h) / 2.),
            p_down: arrow(wide / 2., players_h - arrow_h - 2.),
            p_columns,
            shown,
            player_shown,
        }
    }

    fn model(&self) -> BoardPlan {
        let r = |a: Area| Stats2Rect {
            x: a[0] as f32,
            y: a[1] as f32,
            w: a[2] as f32,
            h: a[3] as f32,
        };
        let c = |a: [f64; 2]| Stats2Column {
            x: a[0] as f32,
            w: a[1] as f32,
        };
        let [name, ping, points, kills, deaths, flags] = self.columns.map(c);
        let [p_name, p_team, p_kills, p_ping] = self.p_columns.map(c);
        BoardPlan {
            tabs: r(self.tabs),
            team1: r(self.teams[0]),
            team2: r(self.teams[1]),
            awards: r(self.awards),
            sheet: r(self.sheet),
            medals: r(self.medals),
            players: r(self.players),
            subject: r(self.subject),
            left_foot: r(self.left_foot),
            mid_foot: r(self.mid_foot),
            right_foot: r(self.right_foot),
            head_h: self.head_h as f32,
            bar_y: self.bar_y as f32,
            bar_h: self.bar_h as f32,
            row_y: self.row_y as f32,
            row_h: self.row_h as f32,
            pitch: self.pitch as f32,
            up: r(self.up),
            down: r(self.down),
            name,
            ping,
            points,
            kills,
            deaths,
            flags,
            award_y: self.award_y as f32,
            award_pitch: self.award_pitch as f32,
            p_row_y: self.p_row_y as f32,
            p_up: r(self.p_up),
            p_down: r(self.p_down),
            p_name,
            p_team,
            p_kills,
            p_ping,
        }
    }
}

fn shows_ping(battle: &BattleController) -> bool {
    battle.scoreboard_port.network() && battle.scoreboard_ctrl.model.state == BoardState::Peek
}

fn plan_for(battle: &BattleController) -> Plan {
    let [w, h] = battle.page_size.map(|v| f64::from(v.max(1)));
    Plan::new(w, h, shows_ping(battle))
}

/// Tell the board how many rows its lists have room for.
fn fit_rows(battle: &mut BattleController, plan: &Plan) {
    let model = &mut battle.scoreboard_ctrl.model;
    model.shown = plan.shown;
    model.clamp();
    model.fit_players(plan.player_shown);
}

/// A ping as the themed board's meter shows it: its text, bars and tone.
pub(super) fn ping_meter(ping: Option<i32>) -> (String, i32, i32) {
    let Some(ms) = ping else {
        return (String::new(), 0, 0);
    };
    let bars = match ms {
        ..60 => 4,
        60..100 => 3,
        100..160 => 2,
        _ => 1,
    };
    let tone = match ms {
        ..100 => 1,
        100..160 => 2,
        _ => 3,
    };
    (ms.to_string(), bars, tone)
}

pub(super) fn sync(
    root: &GameUi,
    lists: &Stats2Lists,
    detail: &VecModel<BattleStatLineModel>,
    battle: &mut BattleController,
) {
    let plan = plan_for(battle);
    fit_rows(battle, &plan);
    let art = battle.board_art().cloned().unwrap_or_default();
    let bm = root.global::<BattleModel>();
    let screen = root.global::<Stats2Model>();
    screen.set_plan(plan.model());

    let model = &battle.scoreboard_ctrl.model;
    let port = &battle.scoreboard_port;
    let end = model.state == BoardState::End;
    let peek_online = port.network() && model.state == BoardState::Peek;
    bm.set_score_page(
        match model.page {
            BoardPage::Details => "details",
            BoardPage::Players => "players",
            BoardPage::Table | BoardPage::Awards => "table",
        }
        .into(),
    );
    bm.set_score_is_end(end);
    bm.set_score_show_ping(peek_online);

    screen.set_title("STATS".into());
    screen.set_team_stats_label(art.word("ifs.stats.teamstatstitle", "Team Stats"));
    screen.set_personal_label(art.word("ifs.Stats.personalstatstitle", "Personal Stats"));
    screen.set_players_label(art.word("game.pause.playerlist", "Player List"));
    screen.set_awards_label(art.word("ifs.stats.awards", "Awards"));
    screen.set_medals_label(art.word("ifs.stats.medals", "Medals"));
    // A player's name: some languages have another word for a thing's.
    let name = || uppercase(&super::text_language::caption_in("PLAYER", "NAME")).into();
    screen.set_name_label(if art.words.contains_key("ifs.MPLobby.name_header") { art.word("ifs.MPLobby.name_header", "Name") } else { name() });
    screen.set_team_label(art.word("ifs.MPLobby.team_header", "Team"));
    screen.set_kills_label(art.word("ifs.Stats.kills", "Kills"));
    screen.set_ping_label(art.word("ifs.MPLobby.ping_header", "Ping"));
    let [points, kills, deaths, flags] = art.icons.clone();
    screen.set_points_icon(points);
    screen.set_kills_icon(kills);
    screen.set_deaths_icon(deaths);
    screen.set_flags_icon(flags);
    screen.set_sort_key(
        match model.mode {
            SortMode::Points => "points",
            SortMode::Kills => "kills",
            SortMode::Deaths => "deaths",
            SortMode::Name => "name",
        }
        .into(),
    );

    let own = model.team;
    let tone = |team: i32| match port.relation(own, team) {
        1.. => 1,
        0 => 0,
        _ => 2,
    };
    let headers = port.teams();
    let team_name = |team: i32| -> SharedString {
        headers[usize::from(team == 2)]
            .as_ref()
            .map_or(String::new(), |t| uppercase(super::text_language::caption(&t.name)))
            .into()
    };
    for side in [1usize, 2] {
        let header = headers[side - 1].as_ref();
        let emblem = header
            .and_then(|t| t.logo.as_deref())
            .and_then(|name| art.emblems.get(name))
            .filter(|emblem| emblem.size().width > 0);
        let team = Stats2Team {
            name: team_name(side as i32),
            score: header
                .map_or(0, |t| t.reinforcements.max(0))
                .to_string()
                .into(),
            tone: tone(side as i32),
            emblem: emblem.cloned().unwrap_or_default(),
            has_emblem: emblem.is_some(),
            more_above: model.can_scroll_up(),
            more_below: model.can_scroll_down(),
        };
        let rows: Vec<Stats2Row> = model.lists[side - 1]
            .iter()
            .enumerate()
            .skip(model.first)
            .take(plan.shown)
            .map(|(index, row)| {
                let (ping_text, ping_bars, ping_tone) =
                    ping_meter(row.ping.filter(|_| peek_online));
                Stats2Row {
                    index: index as i32,
                    name: row.name.to_uppercase().into(),
                    team: SharedString::default(),
                    tone: tone(side as i32),
                    points: row.points.to_string().into(),
                    kills: row.kills.to_string().into(),
                    deaths: row.deaths.to_string().into(),
                    // The flags each captured; every other mode's column reads nought, as in
                    // the game.
                    flags: row.flags.to_string().into(),
                    ping_text: ping_text.into(),
                    ping_bars,
                    ping_tone,
                    local: row.local,
                    human: row.human && !row.local,
                    selected: model.side == side && model.selected == index,
                }
            })
            .collect();
        if side == 1 {
            screen.set_team1(team);
            sync_rows(&lists.team1, &rows);
        } else {
            screen.set_team2(team);
            sync_rows(&lists.team2, &rows);
        }
    }

    if model.page == BoardPage::Players {
        let rows: Vec<Stats2Row> = model
            .players
            .iter()
            .enumerate()
            .skip(model.player_first)
            .take(plan.player_shown)
            .map(|(index, player)| {
                let kills = model.lists[usize::from(player.team == 2)]
                    .iter()
                    .find(|r| r.slot == player.slot)
                    .map_or(0, |r| r.kills);
                let (ping_text, ping_bars, ping_tone) = ping_meter(player.ping);
                Stats2Row {
                    index: index as i32,
                    name: player.name.to_uppercase().into(),
                    team: team_name(player.team),
                    tone: tone(player.team),
                    points: SharedString::default(),
                    kills: kills.to_string().into(),
                    deaths: SharedString::default(),
                    flags: SharedString::default(),
                    ping_text: ping_text.into(),
                    ping_bars,
                    ping_tone,
                    local: player.local,
                    human: !player.local,
                    selected: model.player_selected == index,
                }
            })
            .collect();
        sync_rows(&lists.players, &rows);
    }
    screen.set_players_more_above(model.player_first > 0);
    screen.set_players_more_below(model.player_first + plan.player_shown < model.players.len());

    if model.page == BoardPage::Table {
        let lines: Vec<BattleStatLineModel> = port
            .awards()
            .into_iter()
            .map(|award| {
                let text = award.text.trim();
                let empty = text.is_empty();
                BattleStatLineModel {
                    label: art.word(award.key, award.label),
                    value: if empty {
                        "-".into()
                    } else {
                        text.to_uppercase().into()
                    },
                    empty,
                    tag: SharedString::default(),
                    tag_tone: award.team.filter(|_| !empty).map_or(0, tone),
                }
            })
            .collect();
        let half = lines.len().div_ceil(2);
        sync_rows(&lists.awards_left, &lines[..half]);
        sync_rows(&lists.awards_right, &lines[half..]);
    }

    if let Some(subject) = model
        .subject
        .as_ref()
        .filter(|_| model.page == BoardPage::Details)
    {
        let row = model.lists[usize::from(subject.side == 2)]
            .iter()
            .find(|r| r.slot == subject.slot);
        screen.set_subject_name(subject.name.to_uppercase().into());
        screen.set_subject_team(team_name(subject.side as i32));
        screen.set_subject_tone(tone(subject.side as i32));
        screen.set_subject_points(row.map_or(0, |r| r.points).to_string().into());
        screen.set_subject_kills(row.map_or(0, |r| r.kills).to_string().into());
        screen.set_subject_deaths(row.map_or(0, |r| r.deaths).to_string().into());
        let lines: Vec<BattleStatLineModel> = port
            .personal(subject.slot)
            .into_iter()
            .map(|entry| {
                let text = entry.value.trim();
                // The game's blank row: no label and no dash.
                let blank = entry.key.is_empty();
                let empty = text.is_empty() && !blank;
                BattleStatLineModel {
                    label: if blank { SharedString::default() } else { art.word(entry.key, entry.label) },
                    value: if blank {
                        SharedString::default()
                    } else if empty {
                        "-".into()
                    } else {
                        uppercase(text).into()
                    },
                    empty,
                    tag: SharedString::default(),
                    tag_tone: 0,
                }
            })
            .collect();
        sync_rows(detail, &lines);
        // The medals earned this battle, "Name (count)" as the game lists them; none, a dash.
        let mut medals: Vec<BattleStatLineModel> = port
            .medals(subject.slot)
            .into_iter()
            .map(|(name, count)| {
                let key = format!("game.awards.medal.{name}");
                BattleStatLineModel {
                    label: art.word(&key, medal_word(name)),
                    value: format!("({count})").into(),
                    empty: false,
                    tag: SharedString::default(),
                    tag_tone: 0,
                }
            })
            .collect();
        if medals.is_empty() {
            medals.push(BattleStatLineModel {
                label: SharedString::default(),
                value: "-".into(),
                empty: true,
                tag: SharedString::default(),
                tag_tone: 0,
            });
        }
        sync_rows(&lists.medals, &medals);
    }

    let table = model.page == BoardPage::Table;
    let done = end && table;
    bm.set_score_show_left_foot(!done || port.can_restart());
    let next = port.next().filter(|_| end);
    super::slint_battle::set_next_status(&bm, next);
    bm.set_score_left_foot_label(if let Some(next) = next.filter(|_| done) {
        next.label.as_str().into()
    } else if done {
        art.word("ifs.stats.done", "Done")
    } else {
        art.word("common.back", "Back")
    });
    screen.set_mid_foot_label(if table && peek_online {
        art.word("game.pause.playerlist", "Player List")
    } else {
        SharedString::default()
    });
    screen.set_right_foot_label(match model.page {
        BoardPage::Table => art.word("ifs.Stats.personalstatstitle", "Personal Stats"),
        BoardPage::Players => art.word("ifs.stats.teamstatstitle", "Team Stats"),
        _ => SharedString::default(),
    });
}

/// The board's parts for the keyboard's and pad's Enter, in interface coordinates.
pub(super) fn hotspots(battle: &mut BattleController) {
    let plan = plan_for(battle);
    fit_rows(battle, &plan);
    let [w, h] = battle.page_size.map(|v| f64::from(v.max(1)));
    let ih = battle.height;
    let peek_online = shows_ping(battle);
    let can_done = battle.scoreboard_port.can_restart();
    let model = &battle.scoreboard_ctrl.model;
    let Some(regions) = &mut battle.scoreboard_ctrl.view.theme_hotspots else {
        return;
    };
    regions.clear();
    let mut add = |r: Area, target| {
        regions.push((
            [
                r[0] * 1024. / w,
                r[1] * ih / h,
                (r[0] + r[2]) * 1024. / w,
                (r[1] + r[3]) * ih / h,
            ],
            target,
        ));
    };
    let within =
        |panel: Area, part: Area| [panel[0] + part[0], panel[1] + part[1], part[2], part[3]];
    let table = model.page == BoardPage::Table;
    if table {
        for side in [1usize, 2] {
            let panel = plan.teams[side - 1];
            let [_, _, points, kills, deaths, flags] = plan.columns;
            for (column, mode) in [
                (points, SortMode::Points),
                (kills, SortMode::Kills),
                (deaths, SortMode::Deaths),
                (flags, SortMode::Deaths),
            ] {
                add(
                    within(panel, [column[0], plan.bar_y, column[1], plan.bar_h]),
                    ScoreboardHitTarget::Sort { mode, side },
                );
            }
            let end = model.lists[side - 1].len().min(model.first + plan.shown);
            for index in model.first..end {
                let y = plan.row_y + (index - model.first) as f64 * plan.pitch;
                add(
                    within(panel, [4., y, panel[2] - 8., plan.row_h]),
                    ScoreboardHitTarget::Row { side, index },
                );
            }
            if model.can_scroll_up() {
                add(
                    within(panel, plan.up),
                    ScoreboardHitTarget::Scroll { step: -1, side },
                );
            }
            if model.can_scroll_down() {
                add(
                    within(panel, plan.down),
                    ScoreboardHitTarget::Scroll { step: 1, side },
                );
            }
        }
    }
    if model.page == BoardPage::Players {
        let end = model
            .players
            .len()
            .min(model.player_first + plan.player_shown);
        for index in model.player_first..end {
            let y = plan.p_row_y + (index - model.player_first) as f64 * plan.pitch;
            add(
                within(plan.players, [4., y, plan.players[2] - 8., plan.row_h]),
                ScoreboardHitTarget::Row { side: 1, index },
            );
        }
        add(plan.right_foot, ScoreboardHitTarget::TeamStats);
    }
    let done = model.state == BoardState::End && table;
    if !done || can_done {
        add(
            plan.left_foot,
            if done {
                ScoreboardHitTarget::Done
            } else {
                ScoreboardHitTarget::Back
            },
        );
    }
    if table {
        add(plan.right_foot, ScoreboardHitTarget::Details);
        if peek_online {
            add(plan.mid_foot, ScoreboardHitTarget::Players);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wording_a_loaded_board_uses_the_player_column_in_polish() {
        let test = concat!(module_path!(), "::wording_a_loaded_board_uses_the_player_column_in_polish");
        crate::app::text_language::in_language("pl", test, || {
            let mut catalog = bfe_render::hud_model2::catalog::Catalog::default();
            catalog.select_language("pl");
            let mut art = BoardArt::load(&catalog);
            let name = |art: &BoardArt| art.word("ifs.MPLobby.name_header", "Name");
            assert_eq!(name(&art).as_str(), "GRACZ");
            catalog.push_language([("ifs.MPLobby.name_header", "NAME")]);
            art.refresh_words(&catalog);
            assert_eq!(name(&art).as_str(), "GRACZ");
        });
    }

    #[test]
    fn complete_catalogues_cover_battle_text() {
        use bfe_battle_ui::scoreboard::{AWARDS, PERSONAL, PERSONAL_2005};
        use bfe_render::hud_model2::{captions::{KILL, KILL_2005}, language};
        let mut keys = std::collections::BTreeSet::from(KILL);
        keys.extend(KILL_2005);
        for (_, text) in WORDS.iter().chain(&MEDAL_WORDS).chain(&AWARDS).chain(&PERSONAL).chain(&PERSONAL_2005) {
            if !text.is_empty() { keys.insert(text); }
        }
        for line in include_str!("../../../bfe-client-core/src/online/post_names_2005.tsv").lines().filter(|s| !s.starts_with('#')) {
            if let Some(name) = line.split('\t').nth(2) { keys.insert(name); }
        }
        // Data-driven labels have no English UI literal to extract.
        keys.extend([
            "Pilot", "Copilot", "Main Gunner", "Bombardier", "Left Turret", "Right Turret", "Passenger",
            "Shield", "Land/Takeoff", "Leaving Battlefield", "Accept", "Decline", "Admin", "Say:", "TEAM:",
            "Vote received.", "Command Post {number}", "COMMAND POST {number}", "Play as {hero}?",
            "Battle Droid", "Clone Trooper", "Rebel Soldier", "Stormtrooper", "Darth Vader", "Mos Eisley",
            "Blaster Rifle", "Rocket Launcher", "TIE Fighter", "Conquest", "Hunt", "VICTORY", "DEFEAT",
        ]);
        // Read literal arguments from their call sites so a new caption or
        // message cannot silently disappear from every catalogue at once.
        for source in [
            include_str!("slint_battle.rs"),
            include_str!("slint_battle_stats.rs"),
            include_str!("slint_vote.rs"),
            include_str!("battle.rs"),
            include_str!("battle/screens.rs"),
            include_str!("battle/screens/launcher.rs"),
            include_str!("../../../bfe-client-core/src/spawn_answer.rs"),
            include_str!("battle_fault.rs"),
            include_str!("replay_seek.rs"),
            include_str!("spawn_count.rs"),
            include_str!("../../../bfe-client-core/src/online/chat.rs"),
            include_str!("../../../bfe-client-core/src/online/hud.rs"),
            include_str!("../../../bfe-client-core/src/online/sitout.rs"),
            include_str!("../../../bfe-ui/ui/screens/battle.slint"),
            include_str!("../../../bfe-ui/ui/screens/battle-stats.slint"),
            include_str!("../../../bfe-ui/ui/components/map-vote.slint"),
            include_str!("../../../bfe-battle-ui/src/battle2/playing.rs"),
            include_str!("../../../bfe-battle-ui/src/battle2/end.rs"),
            include_str!("../../../bfe-battle-ui/src/scoreboard/stats.rs"),
            include_str!("../../../bfe-shell/src/loading2/prepared.rs"),
        ] {
            let source = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            for call in ["caption(", "say!(", "counted!(", "message(", "Theme.localized(", "add_caption("] {
                for rest in source.split(call).skip(1) {
                    if let Some((key, _)) = rest.trim_start().strip_prefix('"').and_then(|s| s.split_once('"')) {
                        keys.insert(key);
                    }
                }
            }
        }
        assert!(keys.len() > 300);
        for code in ["fr", "de"] {
            assert!(language::available().any(|lang| lang.code() == code), "{code} is incomplete");
        }
        for lang in language::available().filter(|lang| lang.code() != "en") {
            let missing: Vec<_> = keys.iter().filter(|key| lang.lookup(key).is_none()).collect();
            assert!(missing.is_empty(), "missing {} battle labels: {missing:?}", lang.code());
        }
    }

    #[test]
    fn the_plan_keeps_every_part_in_the_window_and_its_rows_in_their_lists() {
        for (w, h) in [
            (1024., 640.),
            (1280., 800.),
            (1280., 720.),
            (1920., 1080.),
            (2560., 1440.),
            (1024., 768.),
            (1600., 1200.),
        ] {
            for ping in [false, true] {
                let plan = Plan::new(w, h, ping);
                for area in [
                    plan.tabs,
                    plan.teams[0],
                    plan.teams[1],
                    plan.awards,
                    plan.subject,
                    plan.sheet,
                    plan.medals,
                    plan.players,
                    plan.left_foot,
                    plan.mid_foot,
                    plan.right_foot,
                ] {
                    let [x, y, width, height] = area;
                    assert!(
                        x >= 0. && y >= 0. && width > 0. && height > 0.,
                        "{w}x{h} {area:?}"
                    );
                    assert!(
                        x + width <= w + 0.01 && y + height <= h + 0.01,
                        "{w}x{h} {area:?}"
                    );
                }
                assert!(plan.teams[0][1] + plan.teams[0][3] <= plan.awards[1]);
                assert!(plan.awards[1] + plan.awards[3] <= plan.left_foot[1]);
                assert!(plan.shown >= 8, "{w}x{h}: {} rows", plan.shown);
                assert!(plan.row_y + plan.shown as f64 * plan.pitch <= plan.down[1] + 0.01);
                assert!(
                    plan.p_row_y + plan.player_shown as f64 * plan.pitch <= plan.p_down[1] + 0.01
                );
                // The name keeps room beside the numbers.
                assert!(plan.columns[0][1] > 80., "{w}x{h}: {:?}", plan.columns);
                for pair in plan.columns.windows(2) {
                    assert!(
                        pair[0][0] + pair[0][1] <= pair[1][0] + 0.01,
                        "{:?}",
                        plan.columns
                    );
                }
            }
        }
    }

    #[test]
    fn the_chat_band_meets_no_part_of_any_page_and_holds_an_entry_line_and_a_message() {
        for (w, h) in [
            (1024., 640.),
            (1280., 800.),
            (1280., 720.),
            (1920., 1080.),
            (2560., 1440.),
            (1024., 768.),
            (1600., 1200.),
        ] {
            for ping in [false, true] {
                let plan = Plan::new(w, h, ping);
                let [x, y, width, height] = plan.chat;
                assert!(x >= 0. && y >= 0. && x + width <= w && y + height <= h, "{w}x{h} {:?}", plan.chat);
                for area in [
                    plan.tabs, plan.teams[0], plan.teams[1], plan.awards, plan.subject, plan.sheet,
                    plan.medals, plan.players, plan.left_foot, plan.mid_foot, plan.right_foot,
                ] {
                    let [ax, ay, aw, ah] = area;
                    let apart = x + width <= ax || ax + aw <= x || y + height <= ay || ay + ah <= y;
                    assert!(apart, "{w}x{h}: band {:?} meets {area:?}", plan.chat);
                }
                // Clear of the title, centred and at most 2 x 160 px wide.
                assert!(x + width <= w / 2. - CHAT_TITLE_HALF + 0.01, "{w}x{h} {:?}", plan.chat);
                // The chat box's letters are 1.5 % of the width (14 to 22 px), a line 1.6 of
                // them, the entry line one line and 20 px more: both fit, and the box is wide.
                let size = (0.015 * w).clamp(14., 22.);
                assert!(height >= 2. * size * 1.6 + 20., "{w}x{h}: band {height} high");
                assert!(width >= 300., "{w}x{h}: band {width} wide");
            }
        }
    }
}
