//! NetworkSession's match notification and readiness polling. Loading the next
//! battle uses typed launch state; browser URLs and navigation stay out of it.
use super::info::{PrepareError, Server};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};
/// Prepared once per announcement, separate from the fields used to join.
#[derive(Debug, PartialEq, Eq)]
pub struct ScenarioCaption {
    pub title: String,
    pub label: String,
    pub detail: String,
    source: bfe_online::scenario::Labels,
}

pub struct CardText {
    pub title: String,
    pub label: String,
    pub battle: String,
    pub rule: String,
}

#[derive(Debug)]
pub struct NextMatch {
    pub query: String,
    pub family: bfe_family::GameFamily,
    pub map: String,
    pub side: String,
    pub era: String,
    pub ready_at: f64,
    /// The wait first announced, in milliseconds.
    pub wait: f64,
    pub scenario: Option<ScenarioCaption>,
    pub tally: Tally,
    /// The server is being asked whether it runs this battle.
    pub asked: bool,
}

/// Who is ready for the next battle, as the server last told it (`next-battle`). A server that
/// does not take NEXT never does, and it stays empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub ready: u16,
    pub players: u16,
    /// This player is one of those waited for.
    pub counted: bool,
    pub pressed: bool,
    /// The wait is over and the server is still loading the battle.
    pub loading: bool,
}

/// Whole seconds to show for a vote or the next battle. Round the difference
/// in milliseconds to microseconds first so adding a whole number of seconds
/// to a fractional clock cannot show an extra second. Only an expired clock
/// may show zero, as voting still accepts input until the deadline.
pub fn countdown_seconds(ends: f64, now: f64) -> u32 {
    if ends > now {
        (((ends - now) * 1000.).round() / 1_000_000.).ceil().max(1.) as u32
    } else {
        0
    }
}

impl NextMatch {
    // NetworkSession.receive clamps the server's delay and requires a fresh
    // match token. A malformed message never discards the displayed end table.
    pub fn new(query: String, delay: Option<f64>, now: f64) -> Result<Self, &'static str> {
        if query.len() > 2048 { return Err("invalid next match"); }
        let params = bfe_content::mission::Query::parse(&query);
        let token = params.get("match");
        if token.len() != 32
            || !token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid next match");
        }
        // A battle in a namespace this build cannot load is refused when it is
        // announced: the end table's normal error path, before any wait, probe
        // or content. A 2005 battle is joined as a current one is: played or
        // sat out as the gate decides.
        let next = super::selection::Selection::announced(&query)?;
        let delay = delay
            .filter(|d| d.is_finite())
            .unwrap_or(5000.)
            .clamp(0., 120000.);
        Ok(Self {
            query,
            family: next.family,
            map: next.map,
            side: next.side,
            era: next.era,
            ready_at: now + delay,
            wait: delay,
            scenario: None,
            tally: Tally::default(),
            asked: false,
        })
    }

    /// Descriptive text is optional. An invalid extension cannot refuse a valid battle or
    /// substitute the server's actual game, era, mode or rule.
    pub(super) fn read_scenario(&mut self, bytes: &[u8]) {
        use bfe_online::scenario::Labels;
        #[derive(serde::Deserialize)]
        struct Announcement {
            scenario: Labels,
        }
        // Even with every scalar escaped, the two short fields and a server
        // query fit in 4 KiB. Skip larger extensions before allocating strings.
        if bytes.len() > 4096 {
            return;
        }
        let Ok(Announcement { scenario }) = serde_json::from_slice(bytes) else { return };
        self.set_scenario(scenario);
    }

    pub fn refresh_language(&mut self) {
        if let Some(previous) = self.scenario.take() {
            self.set_scenario(previous.source);
        }
    }

    fn set_scenario(&mut self, scenario: bfe_online::scenario::Labels) {
        let CardText { title, label, battle: mut detail, rule } =
            Self::caption(&self.query, self.family, &self.map, &self.side, &self.era, &scenario);
        if !rule.is_empty() {
            detail.push_str(" · ");
            detail.push_str(&rule);
        }
        self.scenario = Some(ScenarioCaption { title, label, detail, source: scenario });
    }

    pub fn caption(
        query: &str,
        family: bfe_family::GameFamily,
        map: &str,
        side: &str,
        era: &str,
        scenario: &bfe_online::scenario::Labels,
    ) -> CardText {
        use crate::captions::{caption, gameplay_rules, scenario_rule};
        use bfe_online::{scenario::{LABEL_LENGTH, TITLE_LENGTH}, text::display_text};
        let fields = bfe_content::mission::Query::parse(query);
        let second = family == bfe_family::GameFamily::Swbf2;
        let game = if second { "BFII" } else { "BF" };
        let era = match era {
            "" if matches!(side, "rep" | "cis") => "CW",
            "" => "GCW",
            era => era,
        };
        let mode = if second { fields.get("mode") } else { "" };
        let mode_name = match mode {
            "" | "conquest" => "Conquest",
            _ => bfe_family::swbf2::mode_name(mode).unwrap_or(mode),
        };
        let heroes = (second && matches!(mode, "" | "con" | "conquest"))
            .then(|| matches!(fields.get("heroes"), "1" | "true"));
        let captures = fields.get("limit").parse().ok()
            .filter(|n| matches!(mode, "ctf" | "1flag") && (1..=100_000).contains(n));
        let on = bfe_online::gameplay_rules::in_query(query);
        let rule = [scenario_rule(heroes, captures), gameplay_rules(on.into_iter().map(|rule| (rule, true)))]
            .into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        let localized = |text: &str| {
            let upper = text.to_uppercase();
            let translated = caption(&upper);
            if translated == upper { caption(text).to_string() } else { translated.to_string() }
        };
        let mut name = bfe_online::scenario::display_title(&scenario.display_name);
        if name.is_empty() {
            let default = if second { bfe_family::swbf2::map_title(map) } else { bfe_family::swbf1::map_title(map) };
            name = display_text(&default.map_or_else(|| map.to_string(), localized), TITLE_LENGTH);
        }
        let label = display_text(&scenario.label, LABEL_LENGTH);
        let battle = format!("{game} · {} · {}", display_text(era, 12).to_uppercase(), display_text(&localized(mode_name), 36));
        CardText { title: name, label, battle, rule }
    }

    /// The name as a heading in capitals. A host's own title never takes the text language's rules.
    pub fn heading(&self) -> String {
        if let Some(scenario) = &self.scenario {
            if !scenario.source.display_name.trim().is_empty() { return scenario.title.to_uppercase(); }
        }
        bfe_render::hud_model2::message::uppercase(&self.title())
    }

    /// The announced battle's match token.
    pub fn token(&self) -> String {
        bfe_content::mission::Query::parse(&self.query).get("match").to_string()
    }

    /// Whether the server is to be asked now, once for each battle: its wait is over.
    pub fn ask(&mut self, now: f64) -> bool {
        let due = !self.asked && now >= self.ready_at;
        self.asked |= due;
        due
    }

    /// The battle's name: the host's for it, or its map's.
    pub fn title(&self) -> String {
        use crate::captions::caption;
        if let Some(scenario) = &self.scenario { return scenario.title.clone(); }
        let title = if self.family == bfe_family::GameFamily::Swbf2 { bfe_family::swbf2::map_title(&self.map) } else { bfe_family::swbf1::map_title(&self.map) };
        title.map_or_else(|| self.map.clone(), |title| {
            let upper = title.to_uppercase();
            let translated = caption(&upper);
            if translated == upper { caption(title).to_string() } else { translated.to_string() }
        })
    }

    /// Takes the server's tally for this battle; one for another battle, or malformed, is ignored.
    pub(super) fn read_tally(&mut self, bytes: &[u8]) {
        #[derive(serde::Deserialize)]
        struct Told {
            #[serde(rename = "match")]
            token: String,
            ready: u16,
            players: u16,
            #[serde(default)]
            counted: bool,
            #[serde(default)]
            pressed: bool,
            #[serde(default)]
            loading: bool,
        }
        if bytes.len() > 1024 { return; }
        let Ok(told) = serde_json::from_slice::<Told>(bytes) else { return };
        if told.token != self.token() || told.ready > told.players { return; }
        self.tally = Tally { ready: told.ready, players: told.players, counted: told.counted, pressed: told.pressed, loading: told.loading };
    }

    pub(super) fn announce(pending: &mut Option<Self>, query: String, delay: Option<f64>, now: f64) -> Result<(), &'static str> {
        let mut next = Self::new(query, delay, now)?;
        if let Some(previous) = pending {
            // A later notice may shorten the wait but cannot keep renewing it.
            next.ready_at = next.ready_at.min(previous.ready_at);
            if next.query == previous.query {
                (next.wait, next.tally, next.asked) = (previous.wait, previous.tally, previous.asked);
            }
        }
        *pending = Some(next);
        Ok(())
    }
}
/// What a probe found: whether the server named the battle asked about, or
/// a version or admission refusal that ends the wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Decided(bool),
    Mismatch(String),
}
/// How long a refused join looks for the server's current battle.
const PATIENCE_MS: f64 = 60_000.;
/// The same once the server said it is between battles: its end table can last a minute, and
/// the next battle then loads.
const BETWEEN_PATIENCE_MS: f64 = 120_000.;
pub struct Probe {
    received: mpsc::Receiver<Answer>,
    cancelled: Arc<AtomicBool>,
    between: Arc<AtomicBool>,
    found: std::cell::RefCell<Option<Answer>>,
}
impl Probe {
    // scheduleRotation polls readiness away from the window thread. The
    // endpoint must advertise the announced match before content is reloaded;
    // a stale /info response still belongs to the previous battle.
    pub fn start(address: String, query: String) -> Self {
        // A listed server reached through the master is asked through the master's signalling
        // whether it runs the announced match (its listing may carry no battle query), and its
        // listing's version is compared with this build's: another version is final at once.
        if let Some(id) = address.strip_prefix(super::info::LISTED) {
            let token = bfe_content::mission::Query::parse(&query).get("match").to_string();
            let (send, received) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = cancelled.clone();
            let id = id.to_string();
            std::thread::spawn(move || {
                match super::info::listed_match_ready(&id, &token, &stop) {
                    Answer::Decided(false) => {}
                    answer => { let _ = send.send(answer); }
                }
            });
            return Self { received, cancelled, between: Default::default(), found: Default::default() };
        }
        // A server loading its next battle answers with the battle before's reply: not yet known.
        Self::spawn(address, move |s| (!s.loading() && s.query == query).then_some(true))
    }
    // After a join refused for content: true once /info names another battle
    // than the one loaded, false while it still names that one (a real mismatch).
    // The end table still names the previous battle. It cannot confirm a
    // mismatch, but a different battle already proves we should rejoin.
    pub fn changed(address: String, loaded: String) -> Self {
        Self::spawn(address, move |s| {
            if s.loading() { None }
            else if s.query != loaded { Some(true) }
            else { s.next.is_none().then_some(false) }
        })
    }
    fn spawn(address: String, decide: impl Fn(&Server) -> Option<bool> + Send + 'static) -> Self {
        let (send, received) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let between = Arc::new(AtomicBool::new(false));
        let waiting = between.clone();
        std::thread::spawn(move || {
            let since = std::time::Instant::now();
            while since.elapsed() < Duration::from_secs(120) {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                match super::info::read_target(&address) {
                    Ok(server) => {
                        if let Some(answer) = decide(&server) {
                            let _ = send.send(Answer::Decided(answer));
                            break;
                        }
                        if server.loading() || server.next.is_some() { waiting.store(true, Ordering::Release); }
                    }
                    // An explicit refusal or another version is final.
                    Err(PrepareError::Refused(text)) => {
                        let _ = send.send(Answer::Mismatch(text));
                        break;
                    }
                    Err(_) => {}
                }
                // The next battle is mostly up within seconds of its time: ask often at first.
                let pause = if since.elapsed() < Duration::from_secs(20) { 250 } else { 1000 };
                std::thread::sleep(Duration::from_millis(pause));
            }
        });
        Self {
            received,
            cancelled,
            between,
            found: Default::default(),
        }
    }
    /// Why a refused join stops looking for the server's current battle, after `waited`
    /// milliseconds without an answer; none while it still waits. A server that was between
    /// battles never confirmed the `refusal`, so that is not the reason given.
    pub(super) fn gave_up(&self, waited: f64, refusal: &str) -> Option<String> {
        let between = self.between.load(Ordering::Acquire);
        (waited > if between { BETWEEN_PATIENCE_MS } else { PATIENCE_MS }).then(|| {
            if between { "battle connection timed out: the server did not start the next battle" } else { refusal }.into()
        })
    }
    fn found(&self) -> Option<Answer> {
        let mut found = self.found.borrow_mut();
        if found.is_none() { *found = self.received.try_recv().ok(); }
        found.clone()
    }
    pub fn ready(&self) -> bool {
        self.answer() == Some(true)
    }
    pub fn answer(&self) -> Option<bool> {
        match self.found() { Some(Answer::Decided(answer)) => Some(answer), _ => None }
    }
    /// The server's version or admission refusal, once known.
    pub fn mismatch(&self) -> Option<String> {
        match self.found() { Some(Answer::Mismatch(text)) => Some(text), _ => None }
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scenario_announcement_keeps_labels_out_of_the_query_and_shows_the_actual_rules() {
        use crate::online::receiver::Receiver;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        for (query, expected) in [
            ("?map=swbf2/yard&side=all&mode=con&heroes=1", "BFII · GCW · Conquest · Heroes on"),
            ("?map=swbf2/yard&side=all&mode=con&heroes=0", "BFII · GCW · Conquest · Heroes off"),
            ("?map=swbf2/yard&side=rep&mode=1flag&era=k&limit=5", "BFII · K · 1-flag CTF · First to 5"),
            ("?map=yard&side=rep", "BF · CW · Conquest"),
            ("?map=yard&side=rep&padAimAssist=1", "BF · CW · Conquest · Controller Aim Assist: On")
        ] {
            let query = format!("{query}&match=0123456789abcdef0123456789abcdef");
            let mut message = serde_json::json!({
                "type": "match", "delayMs": 3000, "query": query,
                "scenario": {"displayName": "Yard\nWest", "label": "Day\u{202e} &heroes=0", "mode": "fake"}
            });
            receiver.message(true, message.to_string().as_bytes(), 42.);
            let next = receiver.next_match.as_ref().unwrap();
            assert_eq!(next.query, query);
            assert_eq!(next.ready_at, 3042.);
            let caption = next.scenario.as_ref().unwrap();
            assert_eq!(caption.title, "Yard West");
            assert_eq!(caption.title, "Yard West");
            assert_eq!(next.heading(), "YARD WEST");
            assert_eq!(caption.label, "Day &heroes=0");
            assert_eq!(caption.detail, expected);
            message["scenario"] = serde_json::json!({"label": 4});
            receiver.message(true, message.to_string().as_bytes(), 45.);
            let next = receiver.next_match.as_ref().unwrap();
            assert_eq!(next.scenario, None);
            assert_eq!(next.ready_at, 3042.);
            assert!(receiver.error().is_none());
        }
    }

    #[test]
    fn results_keep_the_announced_seconds_across_a_clock_boundary() {
        let query = "?map=yard&side=rep&match=0123456789abcdef0123456789abcdef";
        let now = 6_384.020_014;
        let next = NextMatch::new(query.into(), Some(10_000.), now).unwrap();
        assert_eq!(countdown_seconds(next.ready_at, now), 10);
        assert_eq!(countdown_seconds(next.ready_at, now - 0.001), 11);
        assert_eq!(countdown_seconds(next.ready_at, next.ready_at), 0);
    }

    #[test]
    fn an_oversized_caption_is_ignored_without_losing_the_battle() {
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        let query = "?map=yard&side=rep&match=0123456789abcdef0123456789abcdef";
        let message = serde_json::json!({
            "type": "match", "query": query, "scenario": {"label": "word ".repeat(20_000)}
        });
        receiver.message(true, message.to_string().as_bytes(), 0.);
        let next = receiver.next_match.unwrap();
        assert_eq!(next.query, query);
        assert!(next.scenario.is_none());
    }

    #[test]
    fn a_plain_match_replaces_a_scenario_without_retaining_its_title_or_postponing_the_deadline() {
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        let mut announcement = serde_json::json!({
            "type": "match", "delayMs": 3000, "query": "?map=swbf2/kam1&side=rep&match=0123456789abcdef0123456789abcdef",
            "scenario": {}
        });
        receiver.message(true, announcement.to_string().as_bytes(), 30.);
        let next = receiver.next_match.as_ref().unwrap();
        let caption = next.scenario.as_ref().unwrap();
        assert_eq!(caption.title, "Kamino");
        assert_eq!(caption.detail, "BFII · CW · Conquest · Heroes off");
        announcement.as_object_mut().unwrap().remove("scenario");
        announcement["query"] = "?map=yard&side=all&match=1123456789abcdef0123456789abcdef".into();
        receiver.message(true, announcement.to_string().as_bytes(), 100.);
        let next = receiver.next_match.as_ref().unwrap();
        assert_eq!(next.ready_at, 3030.);
        assert!(next.scenario.is_none());
        assert_eq!(next.map, "yard");
    }

    #[test]
    fn later_announcements_do_not_extend_the_first_wait() {
        let query = "?map=nab2&match=0123456789abcdef0123456789abcdef";
        let mut pending = None;
        NextMatch::announce(&mut pending, query.into(), Some(3000.), 10.).unwrap();
        NextMatch::announce(&mut pending, query.into(), Some(3000.), 2000.).unwrap();
        assert_eq!(pending.as_ref().unwrap().ready_at, 3010.);
        NextMatch::announce(&mut pending, query.into(), Some(0.), 2500.).unwrap();
        assert_eq!(pending.unwrap().ready_at, 2500.);
    }
    #[test]
    fn a_tally_belongs_to_the_announced_battle_and_outlives_a_shorter_wait() {
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        let query = "?map=yard&side=rep&match=0123456789abcdef0123456789abcdef";
        let tally = |token: &str, ready: u32| serde_json::json!({"type": "next-battle", "match": token, "ready": ready,
            "players": 2, "counted": true, "pressed": false, "delayMs": 9000, "loading": false}).to_string();
        receiver.message(true, tally("0123456789abcdef0123456789abcdef", 1).as_bytes(), 0.);
        assert!(receiver.next_match.is_none() && receiver.error().is_none(), "nothing is announced yet");
        let mut say = |text: String, now: f64| {
            receiver.message(true, text.as_bytes(), now);
            assert!(receiver.error().is_none());
            let next = receiver.next_match.as_ref().unwrap();
            (next.tally.ready, next.ready_at, next.wait)
        };
        let announced = |delay: u32| serde_json::json!({"type": "match", "query": query, "delayMs": delay}).to_string();
        assert_eq!(say(announced(10_000), 0.), (0, 10_000., 10_000.));
        assert_eq!(say(tally("0123456789abcdef0123456789abcdef", 1), 10.).0, 1);
        assert_eq!(say(tally("1123456789abcdef0123456789abcdef", 2), 20.).0, 1, "another battle's");
        assert_eq!(say(tally("0123456789abcdef0123456789abcdef", 3), 20.).0, 1, "more ready than there are");
        assert_eq!(say("{\"type\":\"next-battle\",\"ready\":\"x\"}".into(), 20.).0, 1);
        assert_eq!(say(announced(3_000), 2_000.), (1, 5_000., 10_000.));
        let next = receiver.next_match.as_mut().unwrap();
        assert!(!next.ask(4_999.) && next.ask(5_000.) && !next.ask(5_001.), "asked once");
        // Told again the same battle is not asked about anew; another in its place is.
        receiver.message(true, announced(3_000).as_bytes(), 6_000.);
        assert!(!receiver.next_match.as_mut().unwrap().ask(6_000.));
        receiver.message(true, announced(3_000).replace("0123", "1123").as_bytes(), 6_000.);
        assert!(receiver.next_match.as_mut().unwrap().ask(6_000.));
    }
    #[test]
    fn readiness_ignores_the_previous_match() {
        use bfe_transport::layout::network_contract as contract;
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, TcpListener},
            time::Instant,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let query = "?map=tat1&match=0123456789abcdef0123456789abcdef";
        let (sent, first) = mpsc::channel();
        let server = std::thread::spawn(move || {
            for (i, q) in ["?map=nab2&match=00000000000000000000000000000000", query]
                .into_iter()
                .enumerate()
            {
                let (mut socket, _) = listener.accept().unwrap();
                // write_fmt may send HTTP in several TCP writes. Read the
                // complete header before closing the mock response socket;
                // unread request bytes would turn close into a TCP reset.
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 256];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                let body=serde_json::json!({"id":"0".repeat(64),"protocol":contract::PROTOCOL,"profile":contract::PROFILE,"simulation":contract::SIMULATION,"content":"fixture","query":q}).to_string();
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
                if i == 0 {
                    sent.send(()).unwrap();
                }
            }
        });
        let probe = Probe::start(address, query.into());
        first.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!probe.ready());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !probe.ready() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        server.join().unwrap();
    }

    // A server that now runs another version answers both probes at once,
    // with the player's version text, instead of after a minute of polling.
    #[test]
    fn another_version_is_reported_at_once() {
        use bfe_transport::layout::network_contract as contract;
        use std::{io::{Read, Write}, net::{Ipv4Addr, TcpListener}, time::Instant};
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 256];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                let body = serde_json::json!({"id": "0".repeat(64), "protocol": contract::PROTOCOL, "profile": contract::PROFILE,
                    "simulation": "bfe-sim-1", "content": "fixture", "query": "?map=tat1&match=0123456789abcdef0123456789abcdef"}).to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        let started = Instant::now();
        for probe in [Probe::start(address.clone(), "?map=tat1&match=0123456789abcdef0123456789abcdef".into()),
            Probe::changed(address.clone(), "?map=nab2".into())]
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            while probe.mismatch().is_none() {
                assert!(Instant::now() < deadline, "no answer");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(probe.mismatch().unwrap().starts_with("This server runs an older version"));
            assert_eq!((probe.answer(), probe.ready()), (None, false));
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        server.join().unwrap();
    }

    #[test]
    fn a_refused_join_follows_only_a_changed_battle() {
        use bfe_transport::layout::network_contract as contract;
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, TcpListener},
            time::Instant,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let now = "?map=tat1&match=0123456789abcdef0123456789abcdef";
        let server = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 256];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                let mut body=serde_json::json!({"id":"0".repeat(64),"protocol":contract::PROTOCOL,"profile":contract::PROFILE,"simulation":contract::SIMULATION,"content":"fixture","query":now});
                // Already on a different battle, announcing a third. No further poll is needed.
                if i == 1 {
                    body["next"] = serde_json::json!({"query":"?map=swbf2/tat2&match=11111111111111111111111111111111"});
                }
                let body = body.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        let answer = |probe: Probe| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(answer) = probe.answer() {
                    return answer;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // The server still plays the loaded battle: a real content mismatch.
        let same = Probe::changed(address.clone(), now.into());
        // Until it says so the refusal stands, for a minute.
        assert_eq!(same.gave_up(60_000., "differs"), None);
        assert_eq!(same.gave_up(60_001., "differs").as_deref(), Some("differs"));
        assert!(!answer(same));
        // It plays another battle now: reload into it.
        assert!(answer(Probe::changed(address, "?map=nab2&match=00000000000000000000000000000000".into())));
        server.join().unwrap();
    }

    // A join refused while the server changes battle: the server answers with the battle before's
    // reply in its loading state (the loaded battle, `next` the one loading) until the next battle
    // runs. The probe keeps asking through the load and then follows the battle that changed; it
    // never takes the loading reply for the loaded battle still running (a final refusal).
    #[test]
    fn a_refused_join_waits_through_a_server_loading_its_next_battle() {
        use bfe_transport::layout::network_contract as contract;
        use std::{io::{Read, Write}, net::{Ipv4Addr, TcpListener}, time::Instant};
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let loaded = "?map=tat1&match=0123456789abcdef0123456789abcdef";
        let next = "?map=swbf2/tat2&match=00000000000000000000000000000000";
        let server = std::thread::spawn(move || {
            for i in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 256];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                let mut body = serde_json::json!({"id": "0".repeat(64), "protocol": contract::PROTOCOL, "profile": contract::PROFILE,
                    "simulation": contract::SIMULATION, "content": "fixture", "query": loaded});
                if i == 0 {
                    // The end table announces the next battle before loading starts.
                    body["next"] = serde_json::json!({"query": next, "delayMs": 0});
                } else if i == 1 {
                    // A loading reply can omit the next query.
                    body["state"] = "loading".into();
                    body["loadingMap"] = "swbf2/tat2".into();
                } else {
                    body["query"] = next.into();
                }
                let body = body.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        let probe = Probe::changed(address, loaded.into());
        let deadline = Instant::now() + Duration::from_secs(10);
        let answer = loop {
            if let Some(answer) = probe.answer() {
                break answer;
            }
            assert!(Instant::now() < deadline, "no answer");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(answer, "the loading reply was taken for the loaded battle still running");
        // A minute's end table and the load after it fit the wait, which never ends in the
        // refusal the server did not confirm.
        assert_eq!(probe.gave_up(120_000., "differs"), None);
        assert!(probe.gave_up(120_001., "differs").unwrap().contains("did not start the next battle"));
        server.join().unwrap();
    }

    #[test]
    fn match_notification_validates_token_and_clamps_delay() {
        let query = "?map=tat1&side=rep&match=0123456789abcdef0123456789abcdef";
        assert_eq!(
            NextMatch::new(query.into(), Some(-1.), 10.)
                .unwrap()
                .ready_at,
            10.
        );
        assert_eq!(
            NextMatch::new(query.into(), Some(200000.), 10.)
                .unwrap()
                .ready_at,
            120010.
        );
        assert_eq!(
            NextMatch::new(query.into(), None, 10.).unwrap().ready_at,
            5010.
        );
        assert!(NextMatch::new("?map=tat1".into(), None, 0.).is_err());
    }
}
