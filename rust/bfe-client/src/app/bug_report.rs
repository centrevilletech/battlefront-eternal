//! The pause menu's bug report sheet: what the player typed, how its send goes, and what the
//! battle was when the menu opened.
//!
//! The sheet itself is a screen of the pause menu (`bfe_battle_ui::pause`); this holds the
//! message and the send. Reading the logs and talking to the report service happen on a thread
//! of their own (`bfe_desktop::bug_report::deliver`): the frame never waits for either. One
//! send runs at a time and a new one is not started within the service's gap of the last.
//! `BFE_BUG_REPORT_URL` names another address for tests and rigs.
use super::text_language::{caption, told};
use bfe_desktop::bug_report::{self as report, Outcome, Report};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// What the game includes with the player's message.
pub(super) const NOTE: &str = "Your report includes your message, game logs, system details and a small screenshot of the battle.";
const SENDING: &str = "Sending...";
const SENT: &str = "Sent, thank you.";
/// How long the thanks stands before the pause menu comes back.
const THANKS: Duration = Duration::from_millis(1600);
/// The picture's width: enough to see where the player stood, small enough to mail.
const PICTURE_WIDTH: usize = 480;

/// The battle at the moment the pause menu opened: most reports are "here, this broke".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Moment {
    /// Game, map, mode, era, offline or online and the server, battle time.
    pub battle: String,
    /// Team, unit, where the player stood and what he was in.
    pub player: String,
    /// Movement and fire bindings and how often each was pressed this battle: a key the
    /// window never delivered reads as no presses beside its binding. Device names and
    /// counts only, never typed text.
    pub controls: String,
    /// Retained GL attachments before the first paused draw replaces them.
    pub playing: String,
    /// The battle in a few words, for the mail's subject.
    pub title: String,
}

/// What the client knows beside the battle, gathered when SEND is pressed.
#[derive(Clone, Debug, Default)]
pub(super) struct Env {
    /// The optional public nickname chosen on this sheet, separate from diagnostic facts.
    pub public_credit: Option<String>,
    /// Build, simulation, system, graphics, display, settings and games, in that order.
    pub facts: Vec<(String, String)>,
    /// The build in a few words, for the mail's subject.
    pub build: String,
    /// The preparations' records, by label: their short values (the content generations) are
    /// added to the `simulation` fact by the send's thread.
    pub records: Vec<(String, PathBuf)>,
    pub log_places: Vec<PathBuf>,
    pub save_dir: PathBuf,
}

/// The same check applies to the profile suggestion and to a nickname typed for one report.
/// Don't suggest a computer account, a server roster entry or the default player slot.
pub(super) fn credit_name(value: &str) -> Option<&str> {
    use bfe_shell::profile::{DEFAULT_PLAYER_NAME, PLAYER_NAME_LIMIT};
    let name = value.trim();
    if name.eq_ignore_ascii_case(DEFAULT_PLAYER_NAME) || name.chars().count() > PLAYER_NAME_LIMIT {
        return None;
    }
    report::Scrubber::default().credit_name(value)
}

/// Names and secrets stay out of the settings and preparation records, even with credit on.
pub(super) fn names_the_player(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["name", "password", "token", "secret", "key"].iter().any(|word| key.contains(word)) && !key.ends_with("keys")
}

/// The short values of a preparation's record at `path` (its versions and generations),
/// whatever they are named; lists and long texts stay out.
fn record_marks(path: &std::path::Path) -> String {
    let Some(serde_json::Value::Object(record)) = std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()) else {
        return "none".to_string();
    };
    let mut out = String::new();
    let mut entries: Vec<_> = record.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    for (key, value) in entries {
        let short = match value {
            serde_json::Value::Number(number) => number.to_string(),
            serde_json::Value::Bool(flag) => flag.to_string(),
            serde_json::Value::String(text) if !text.is_empty() && text.len() <= 40 => text.clone(),
            _ => continue,
        };
        if out.len() < 600 && !names_the_player(key) {
            out.push_str(&format!("{key}={short} "));
        }
    }
    if out.is_empty() { "no short values".to_string() } else { out.trim_end().to_string() }
}

/// The frame behind the menu, on its way to a small PNG.
#[derive(Default)]
enum Picture {
    #[default]
    None,
    /// A thread is shrinking and packing it.
    Pending,
    Ready(Vec<u8>),
}

enum Phase {
    /// The player types.
    Editing,
    /// SEND was pressed too soon after the last report: the sheet counts the wait down.
    Wait,
    Sending(mpsc::Receiver<Outcome>),
    /// It went: the thanks stands until this moment has passed.
    Sent(Instant),
    Failed { reason: String, saved: Option<PathBuf> },
}

/// What the sheet shows under the message box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct View {
    pub note: String,
    /// 0 plain, 1 sent, 2 not sent.
    pub tone: i32,
    pub detail: String,
    /// Being sent or just sent: the box and SEND rest.
    pub busy: bool,
}

pub(super) struct BugSheet {
    /// The player's message, kept until it is sent.
    pub text: String,
    phase: Phase,
    last_send: Option<Instant>,
    /// The pause menu's opens this sheet has seen.
    opens: usize,
    moment: Moment,
    /// Measurements of the same frame as the picture, before the pause blur.
    frame: String,
    picture: Arc<Mutex<Picture>>,
    picture_due: bool,
    /// The message box is to be given `text` (a new battle's empty box, a message cut to the
    /// limit, a box emptied by a send): otherwise the box is the one that changes it.
    pub push_text: bool,
}

impl Default for BugSheet {
    fn default() -> Self {
        Self {
            text: String::new(),
            phase: Phase::Editing,
            last_send: None,
            opens: 0,
            moment: Moment::default(),
            frame: String::new(),
            picture: Arc::default(),
            picture_due: false,
            push_text: true,
        }
    }
}

/// The address reports go to: the released one unless a rig names another.
fn endpoint() -> String {
    std::env::var("BFE_BUG_REPORT_URL").ok().filter(|url| !url.trim().is_empty()).unwrap_or_else(|| report::ENDPOINT.to_string())
}

impl BugSheet {
    /// The pause menu has been opened `opens` times: `true` once for each new opening, when the
    /// battle's moment is to be taken (and its picture, from the next frame drawn).
    pub fn opened(&mut self, opens: usize) -> bool {
        if opens == self.opens {
            return false;
        }
        self.opens = opens;
        self.frame.clear();
        self.picture_due = true;
        *self.picture.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Picture::None;
        true
    }

    pub fn set_moment(&mut self, moment: Moment) {
        self.moment = moment;
    }

    /// The next frame drawn of the battle is wanted as the report's picture.
    pub fn picture_due(&self) -> bool {
        self.picture_due
    }

    /// The pause menu closed before a frame could be taken.
    pub fn picture_not_taken(&mut self) {
        self.picture_due = false;
    }

    /// Takes the battle's frame (RGBA rows from the bottom up, as the graphics library reads
    /// them) and has a thread make the small PNG of it.
    pub fn take_picture(&mut self, pixels: Result<Vec<u8>, String>, size: [i32; 2], frame: String) {
        self.frame = frame;
        self.picture_due = false;
        let pixels = match pixels {
            Ok(pixels) => pixels,
            Err(error) => {
                if !self.frame.is_empty() {
                    self.frame.push_str(", ");
                }
                self.frame.push_str(&format!("screenshot failed ({error})"));
                return;
            }
        };
        let (Ok(width), Ok(height)) = (usize::try_from(size[0]), usize::try_from(size[1])) else { return };
        if width == 0 || height == 0 || pixels.len() < width * height * 4 {
            return;
        }
        if !self.frame.is_empty() {
            let start = height / 2 * width * 4;
            let row = &pixels[start..start + width * 4];
            let output = crate::graphics::diagnostics::row_summary(row, 1.);
            self.frame.push_str(&format!(", output {output}"));
        }
        let slot = Arc::clone(&self.picture);
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Picture::Pending;
        let work = move || {
            let made = png_of(&pixels, width, height).map_or(Picture::None, Picture::Ready);
            *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = made;
        };
        if std::thread::Builder::new().name("bug-report-picture".into()).spawn(work).is_err() {
            *self.picture.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Picture::None;
        }
    }

    /// The message box changed. No more than the report takes is kept; `true` when the box
    /// holds more and must be given the kept text back.
    pub fn edited(&mut self, text: &str) -> bool {
        self.text = text.chars().take(report::MESSAGE_LIMIT).collect();
        if matches!(self.phase, Phase::Wait) {
            self.phase = Phase::Editing;
        }
        let cut = self.text.len() != text.len();
        self.push_text |= cut;
        cut
    }

    /// SEND was pressed: starts the send, unless one runs, one has just gone, or the last
    /// report is too recent (the sheet then says how long to wait).
    pub fn send(&mut self, env: Env) {
        let url = endpoint();
        self.send_with(env, move |report| report::deliver(&report, &url, Duration::from_secs(report::SEND_TIMEOUT_SECS.into())));
    }

    fn send_with(&mut self, env: Env, deliver: impl FnOnce(Report) -> Outcome + Send + 'static) {
        if self.busy() {
            return;
        }
        // Keyboard and controller SEND can arrive independently of the disabled button.
        let public_credit = match env.public_credit.as_deref() {
            Some(value) => {
                let Some(name) = credit_name(value) else { return };
                Some(name.to_owned())
            }
            None => None,
        };
        if report::wait_left(self.last_send.map(|at| at.elapsed())).is_some() {
            self.phase = Phase::Wait;
            return;
        }
        let mut facts = env.facts;
        facts.push(("battle".to_string(), self.moment.battle.clone()));
        facts.push(("player".to_string(), self.moment.player.clone()));
        if !self.moment.playing.is_empty() {
            facts.push(("before pause".to_string(), self.moment.playing.clone()));
        }
        if !self.frame.is_empty() {
            facts.push(("frame".to_string(), self.frame.clone()));
        }
        if !self.moment.controls.is_empty() {
            facts.push(("controls".to_string(), self.moment.controls.clone()));
        }
        let mut report = Report {
            message: self.text.clone(),
            public_credit,
            subject: format!("Bug report: {}, {}", env.build, self.moment.title),
            facts,
            memory_logs: vec![(report::CLIENT_LOG.to_string(), crate::client_log::text())],
            log_places: env.log_places,
            screenshot_png: None,
            save_dir: env.save_dir,
        };
        let picture = Arc::clone(&self.picture);
        let records = env.records;
        let (tx, rx) = mpsc::channel();
        let work = move || {
            if let Some((_, simulation)) = report.facts.iter_mut().find(|(name, _)| name == "simulation") {
                for (label, path) in &records {
                    simulation.push_str(&format!("; {label}: {}", record_marks(path)));
                }
            }
            report.screenshot_png = wait_for(&picture);
            let _ = tx.send(deliver(report));
        };
        self.last_send = Some(Instant::now());
        self.phase = match std::thread::Builder::new().name("bug-report".into()).spawn(work) {
            Ok(_) => Phase::Sending(rx),
            Err(error) => Phase::Failed { reason: format!("the game could not start the send ({error})."), saved: None },
        };
    }

    /// Once a frame while the sheet is up: takes the send's answer. `true` when the thanks has
    /// stood long enough and the sheet is to give way to the pause menu.
    pub fn step(&mut self) -> bool {
        if let Phase::Sending(answer) = &self.phase {
            match answer.try_recv() {
                Ok(Outcome::Sent { files }) => {
                    eprintln!("bug report: sent{}", if files { " with its files" } else { " (text fields only)" });
                    self.text.clear();
                    self.push_text = true;
                    self.phase = Phase::Sent(Instant::now() + THANKS);
                }
                Ok(Outcome::Failed { reason, detail, saved }) => {
                    eprintln!("bug report: not sent: {reason} {detail}");
                    self.phase = Phase::Failed { reason, saved };
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.phase = Phase::Failed { reason: "the send stopped before it finished.".to_string(), saved: None };
                }
            }
        }
        if matches!(self.phase, Phase::Sent(until) if Instant::now() >= until) {
            self.phase = Phase::Editing;
            return true;
        }
        false
    }

    /// The sheet was left (CANCEL, Escape): a failure's note or a wait's does not greet the
    /// next visit. A send that runs goes on, and its answer is taken when the sheet is next up.
    pub fn left(&mut self) {
        if matches!(self.phase, Phase::Wait | Phase::Failed { .. } | Phase::Sent(_)) {
            self.phase = Phase::Editing;
        }
    }

    /// Being sent, or just sent: nothing on the sheet changes meanwhile.
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Sending(_) | Phase::Sent(_))
    }

    pub fn view(&self) -> View {
        let plain = |note: &str, tone, busy| View { note: caption(note).to_string(), tone, detail: String::new(), busy };
        match &self.phase {
            Phase::Editing => plain(NOTE, 0, false),
            // Counted down as it stands; once the wait is over the plain note is back.
            Phase::Wait => match report::wait_left(self.last_send.map(|at| at.elapsed())) {
                Some(seconds) => plain(&say!("A report has just been sent. The next can go in {n} s.", n = seconds), 2, false),
                None => plain(NOTE, 0, false),
            },
            Phase::Sending(_) => plain(SENDING, 0, true),
            Phase::Sent(_) => plain(SENT, 1, true),
            Phase::Failed { reason, saved } => View {
                note: say!("Not sent: {reason}", reason = told(reason)),
                tone: 2,
                detail: saved.as_ref().map_or_else(
                    || caption("Your message is still in the box.").to_string(),
                    |path| say!("Nothing is lost: the report is saved as {file}", file = path.display()),
                ),
                busy: false,
            },
        }
    }
}

/// The picture for a report: waits a moment for one still being made.
fn wait_for(picture: &Mutex<Picture>) -> Option<Vec<u8>> {
    for _ in 0..40 {
        match &*picture.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) {
            Picture::Ready(png) => return Some(png.clone()),
            Picture::None => return None,
            Picture::Pending => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// A frame of `width` by `height` RGBA pixels, rows from the bottom up, shrunk by a whole
/// factor to at most [`PICTURE_WIDTH`] across: RGB rows from the top down, and their size.
fn shrink(pixels: &[u8], width: usize, height: usize) -> (Vec<u8>, usize, usize) {
    let factor = width.div_ceil(PICTURE_WIDTH).max(1);
    let (out_width, out_height) = ((width / factor).max(1), (height / factor).max(1));
    let (span_x, span_y) = (factor.min(width), factor.min(height));
    let mut out = Vec::with_capacity(out_width * out_height * 3);
    for row in 0..out_height {
        for column in 0..out_width {
            let mut sum = [0usize; 3];
            for y in 0..span_y {
                // The picture's top row is the frame's last.
                let line = (height - 1).saturating_sub(row * factor + y) * width;
                for x in 0..span_x {
                    let at = (line + (column * factor + x).min(width - 1)) * 4;
                    for (channel, total) in sum.iter_mut().enumerate() {
                        *total += usize::from(pixels[at + channel]);
                    }
                }
            }
            let count = span_x * span_y;
            out.extend(sum.map(|total| u8::try_from((total + count / 2) / count).unwrap_or(u8::MAX)));
        }
    }
    (out, out_width, out_height)
}

fn png_of(pixels: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let (rgb, width, height) = shrink(pixels, width, height);
    let mut png = Vec::with_capacity(rgb.len() / 2);
    let mut encoder = png::Encoder::new(&mut png, u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(&rgb).ok()?;
    Some(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env {
            public_credit: None,
            facts: vec![("client".into(), "preview 425".into())],
            build: "preview 425".into(),
            records: Vec::new(),
            log_places: Vec::new(),
            save_dir: PathBuf::from("logs"),
        }
    }

    #[test]
    fn public_credit_accepts_only_a_deliberately_chosen_nickname() {
        assert_eq!(credit_name("  Lúcio 7  "), Some("Lúcio 7"));
        for private in ["", "  ", "player 1", "PLAYER 1", "pilot@example.org", "10.0.0.1", "[::1]:8080",
                        "/home/pilot", "C:\\Users\\pilot", "Pilot\nheader", "Pilot\u{202e}X", "token=abc", "12345678901234567",
                        "+1 202-555-0147", "2025550147", "Pilot\u{2028}X", "Pilot\u{2029}"] {
            assert_eq!(credit_name(private), None, "{private:?}");
        }
        assert!(credit_name(&"ü".repeat(32)).is_some());
        assert!(credit_name(&"ü".repeat(33)).is_none());

        let mut sheet = BugSheet::default();
        sheet.edited("Something is missing.");
        let with_name = |name: &str| Env { public_credit: Some(name.to_string()), ..env() };
        sheet.send_with(with_name("PLAYER 1"), |_| panic!("invalid nickname sent"));
        assert!(!sheet.view().busy && sheet.last_send.is_none());
        let (tx, rx) = mpsc::channel();
        sheet.send_with(with_name("  Green Pilot  "), move |report| {
            tx.send(report).unwrap();
            Outcome::Sent { files: true }
        });
        let sent = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(sent.public_credit.as_deref(), Some("Green Pilot"));
        assert_eq!(sent.message, "Something is missing.");
        let form = report::prepare(&sent, &report::Scrubber::default(), "");
        assert!(form.fields.contains(&("public_credit".into(), "Green Pilot".into())));
        assert!(!String::from_utf8_lossy(&form.files[0].bytes).contains("Green Pilot"));
    }

    /// A stand-in report service on this machine: answers each request in turn with the next of
    /// `answers` and hands back what it was sent.
    fn service(answers: Vec<(&'static str, String)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/f/test", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let answer = |(status, body): (&str, String)| {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let (mut length, mut line) = (0, String::new());
                while stream.read_line(&mut line).unwrap() > 2 {
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut form = vec![0; length];
                stream.read_exact(&mut form).unwrap();
                write!(stream.get_mut(), "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                String::from_utf8_lossy(&form).into_owned()
            };
            answers.into_iter().map(answer).collect()
        });
        (endpoint, served)
    }

    #[test]
    fn a_name_the_service_repeats_never_reaches_the_log_or_the_next_report() {
        const NAME: &str = "Echo Nova 7";
        let _disk = crate::client_log::DISK_TESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let folder = std::env::temp_dir().join(format!("bfe-bug-echo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        crate::client_log::write_to(&folder, "bug-echo-test header");
        // The first report, with credit, is refused by a service that repeats the name everywhere.
        let echo = format!(r#"{{"ok":false,"error":"{NAME}","errors":[{{"code":"{NAME}","field":"{NAME}","message":"{NAME} is not allowed"}}]}}"#);
        let refused = ("422 Unprocessable Entity", echo);
        let (endpoint, served) = service(vec![refused.clone(), refused.clone(), refused, ("200 OK", r#"{"ok":true}"#.into())]);
        let send = |sheet: &mut BugSheet, public_credit: Option<&str>| {
            let url = endpoint.clone();
            let env = Env { public_credit: public_credit.map(str::to_owned), log_places: vec![folder.clone()], save_dir: folder.clone(), ..env() };
            sheet.send_with(env, move |report| report::deliver(&report, &url, Duration::from_secs(10)));
        };
        let mut sheet = BugSheet::default();
        sheet.edited("The lift is stuck.");
        send(&mut sheet, Some(NAME));
        assert!(!settle(&mut sheet));
        let view = sheet.view();
        assert_eq!(view.note, "Not sent: the report service refused it (answer 422).");
        assert!(!view.detail.contains(NAME));
        assert!(!crate::client_log::text().contains(NAME), "the session's lines");
        // The second, without credit, carries those lines and says nothing of the name.
        sheet.last_send = None;
        send(&mut sheet, None);
        assert!(settle(&mut sheet), "the second report goes");
        let forms = served.join().unwrap();
        assert_eq!(forms.iter().map(|form| form.matches(NAME).count()).collect::<Vec<_>>(), [1, 1, 0, 0]);
        assert!(forms[3].contains("filename=\"bug-report.txt\"") && forms[3].contains(report::CLIENT_LOG));
        // And on disk: the client's log, the saved report, everything in the folder.
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            assert!(!String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains(NAME), "{}", path.display());
            names.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
        assert!(names.iter().any(|name| name.starts_with("bug-report-")), "{names:?}");
        let log = std::fs::read_to_string(folder.join(report::CLIENT_FILE)).unwrap();
        assert!(log.contains("bug report: not sent: the report service refused it (answer 422)."), "{log}");
        crate::client_log::stop_writing();
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn the_credit_rests_until_a_slow_service_has_answered() {
        use bfe_battle_ui::pause::menu::{PauseMenu, BUG_CREDIT};
        let surface = bfe_battle_ui::surface::OwnedUiSurface::new(1024, 768);
        let settings = std::collections::BTreeMap::new();
        let mut menu = PauseMenu::new();
        menu.bug_credit_suggestion = "Green Pilot".into();
        menu.open("key", 768.);
        for key in ["ArrowUp", "Enter"] {
            menu.handle_key(key, true, false, &surface, &settings);
        }
        menu.set_bug_credit(true);
        let mut sheet = BugSheet::default();
        let (answer, held) = mpsc::channel();
        sheet.send_with(Env { public_credit: menu.bug_credit().map(str::to_owned), ..env() }, move |report| {
            assert_eq!(report.public_credit.as_deref(), Some("Green Pilot"));
            held.recv().unwrap()
        });
        let mut press = |sheet: &BugSheet| {
            menu.bug_busy = sheet.busy();
            menu.focus_bug_report(BUG_CREDIT);
            menu.handle_key("Enter", true, false, &surface, &settings);
            menu.bug_credit().map(str::to_owned)
        };
        for _ in 0..3 {
            assert!(!sheet.step());
            assert_eq!(press(&sheet).as_deref(), Some("Green Pilot"), "the name is still on its way");
        }
        answer.send(Outcome::Failed { reason: "busy".into(), detail: String::new(), saved: None }).unwrap();
        assert!(!settle(&mut sheet));
        assert_eq!(press(&sheet), None, "the switch answers again");
    }

    #[test]
    fn a_record_gives_its_short_values_and_settings_that_name_the_player_stay_out() {
        for key in ["playerName", "profileName", "serverPassword", "authToken", "hostKey"] {
            assert!(names_the_player(key), "{key}");
        }
        for key in ["shadows", "frameLimit", "menuTheme", "invertMouse", "stickyKeys"] {
            assert!(!names_the_player(key), "{key}");
        }
        let dir = std::env::temp_dir().join(format!("bfe-bug-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".prepare.json");
        std::fs::write(&path, r#"{"version":2,"game":"","done":["shell","hud"],"generation":16,"sound":"enhanced","ownerName":"x","note":"0123456789012345678901234567890123456789-too-long"}"#).unwrap();
        assert_eq!(record_marks(&path), "generation=16 sound=enhanced version=2");
        assert_eq!(record_marks(&dir.join("missing.json")), "none");
        // The send's thread adds the records to the simulation fact.
        let mut sheet = BugSheet::default();
        let mut env = env();
        env.facts.push(("simulation".into(), "bfe-sim-37".into()));
        env.records = vec![("2004 content record".into(), path), ("2005 content record".into(), dir.join("missing.json"))];
        let (seen, sent) = mpsc::channel();
        sheet.send_with(env, move |report| {
            seen.send(report).unwrap();
            Outcome::Sent { files: false }
        });
        let report = sent.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(report.facts[1].1, "bfe-sim-37; 2004 content record: generation=16 sound=enhanced version=2; 2005 content record: none");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Runs the sheet's send to its answer.
    fn settle(sheet: &mut BugSheet) -> bool {
        for _ in 0..400 {
            if sheet.step() {
                return true;
            }
            if !matches!(sheet.phase, Phase::Sending(_) | Phase::Sent(_)) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the send never answered");
    }

    #[test]
    fn a_report_carries_the_message_the_moment_and_the_session_lines_and_then_thanks() {
        let mut sheet = BugSheet::default();
        assert_eq!(sheet.view(), View { note: NOTE.to_string(), tone: 0, detail: String::new(), busy: false });
        assert!(NOTE.contains("your message") && NOTE.contains("logs") && NOTE.contains("system details"), "the player is told what goes");
        sheet.set_moment(Moment {
            playing: "resolve dark".into(),
            battle: "Battlefront II, map tat2".into(),
            player: "team 1, position [1.0, 2.0, 3.0]".into(),
            controls: "forward KeyW; presses KeyW 2, KeyA 0".into(),
            title: "Battlefront II tat2".into(),
        });
        sheet.frame = "resolve bright".into();
        assert!(!sheet.edited("The floor is missing."));
        eprintln!("bug-sheet-test line kept for the report");
        let (seen, sent) = mpsc::channel();
        sheet.send_with(env(), move |report| {
            seen.send(report).unwrap();
            Outcome::Sent { files: true }
        });
        assert!(sheet.view().busy && sheet.view().note == SENDING);
        // A second press while it goes starts nothing.
        sheet.send_with(env(), |_| panic!("a second send while one runs"));
        let report = sent.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(report.message, "The floor is missing.");
        assert_eq!(report.public_credit, None);
        assert_eq!(report.subject, "Bug report: preview 425, Battlefront II tat2");
        let names: Vec<&str> = report.facts.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["client", "battle", "player", "before pause", "frame", "controls"]);
        assert_eq!(report.facts[2].1, "team 1, position [1.0, 2.0, 3.0]");
        assert_eq!(report.facts[3].1, "resolve dark");
        assert_eq!(report.facts[4].1, "resolve bright");
        assert_eq!(report.facts[5].1, "forward KeyW; presses KeyW 2, KeyA 0");
        assert_eq!(report.memory_logs[0].0, report::CLIENT_LOG);
        assert!(report.memory_logs[0].1.contains("bug-sheet-test line kept for the report\n"));
        assert_eq!(report.screenshot_png, None, "no frame was taken");
        // The thanks, then back to the pause menu with an empty box.
        let began = Instant::now();
        while !matches!(sheet.phase, Phase::Sent(_)) {
            assert!(!sheet.step() && began.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sheet.view(), View { note: SENT.to_string(), tone: 1, detail: String::new(), busy: true });
        sheet.send_with(env(), |_| panic!("a send during the thanks"));
        assert!(settle(&mut sheet), "the sheet gives way to the pause menu");
        assert!(began.elapsed() >= THANKS && sheet.text.is_empty());
        // The next report waits out the gap, and says so.
        sheet.edited("Another thing.");
        sheet.send_with(env(), |_| panic!("a send inside the gap"));
        let view = sheet.view();
        assert!(view.tone == 2 && !view.busy && view.note.starts_with("A report has just been sent. The next can go in "), "{view:?}");
        assert_eq!(sheet.text, "Another thing.");
        // Typing on takes the wait's note away; leaving the sheet does too.
        sheet.edited("Another thing!");
        assert_eq!(sheet.view().note, NOTE);
    }

    #[test]
    fn a_report_that_does_not_go_keeps_the_message_and_shows_where_it_was_saved() {
        let mut sheet = BugSheet::default();
        sheet.edited("Typed once.");
        sheet.send_with(env(), |_| Outcome::Failed {
            reason: "the report service could not be reached. Check the internet connection.".into(),
            detail: "io: Connection refused".into(),
            saved: Some(PathBuf::from("logs/bug-report-20261203-182511.txt")),
        });
        assert!(!settle(&mut sheet));
        let view = sheet.view();
        assert_eq!(view.note, "Not sent: the report service could not be reached. Check the internet connection.");
        assert_eq!((view.tone, view.busy), (2, false));
        assert_eq!(view.detail, "Nothing is lost: the report is saved as logs/bug-report-20261203-182511.txt");
        assert_eq!(sheet.text, "Typed once.", "nothing typed is lost");
        sheet.left();
        assert_eq!(sheet.view().note, NOTE);
        assert_eq!(sheet.text, "Typed once.");
        // A send whose thread dies is a failure too, never a sheet stuck on "Sending".
        let mut sheet = BugSheet::default();
        sheet.send_with(env(), |_| panic!("the send's thread died"));
        assert!(!settle(&mut sheet));
        assert_eq!(sheet.view().note, "Not sent: the send stopped before it finished.");
    }

    #[test]
    fn the_message_takes_no_more_than_the_report_does() {
        let mut sheet = BugSheet::default();
        assert!(sheet.edited(&"é".repeat(report::MESSAGE_LIMIT + 5)), "the box is given the kept text back");
        assert_eq!(sheet.text.chars().count(), report::MESSAGE_LIMIT);
        assert!(!sheet.edited("short"));
    }

    #[test]
    fn a_failed_frame_read_keeps_the_error_in_the_report() {
        let mut sheet = BugSheet::default();
        assert!(sheet.opened(1));
        sheet.take_picture(Err("native scene GL error 1282".into()), [4, 2], String::new());
        sheet.edited("The room is black.");
        let (tx, rx) = mpsc::channel();
        sheet.send_with(env(), move |report| {
            tx.send(report).unwrap();
            Outcome::Sent { files: false }
        });
        let report = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(report.screenshot_png.is_none());
        assert!(report.facts.iter().any(|(name, value)| name == "frame" && value.contains("GL error 1282")));
    }

    #[test]
    fn each_opening_of_the_menu_asks_for_one_moment_and_one_picture() {
        let mut sheet = BugSheet::default();
        assert!(!sheet.opened(0) && !sheet.picture_due());
        assert!(sheet.opened(1) && sheet.picture_due());
        assert!(!sheet.opened(1));
        // A 4 by 2 frame, bottom row first: the picture is the same pixels with the top row first.
        let frame: Vec<u8> = (0..8u8).flat_map(|n| [n * 10, n * 10 + 1, n * 10 + 2, 255]).collect();
        sheet.take_picture(Ok(frame), [4, 2], "scene".into());
        assert_eq!(sheet.frame, "scene, output mean 56.0, dark 0/4, nonfinite 0");
        assert!(!sheet.picture_due());
        let png = wait_for(&sheet.picture).expect("a picture is made");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // A frame that could not be read leaves the report without a picture, and the next
        // opening asks again.
        assert!(sheet.opened(2));
        assert!(sheet.frame.is_empty());
        sheet.take_picture(Err("no frame".into()), [4, 2], String::new());
        assert_eq!(wait_for(&sheet.picture), None);
        assert!(sheet.opened(3));
        sheet.picture_not_taken();
        assert!(!sheet.picture_due());
    }

    #[test]
    fn a_frame_is_shrunk_by_a_whole_factor_and_turned_the_right_way_up() {
        // Small frames keep their pixels: rows turned over, alpha dropped.
        let frame: Vec<u8> = (0..8u8).flat_map(|n| [n * 10, n * 10 + 1, n * 10 + 2, 255]).collect();
        let (rgb, width, height) = shrink(&frame, 4, 2);
        assert_eq!((width, height), (4, 2));
        assert_eq!(&rgb[..6], [40, 41, 42, 50, 51, 52], "the frame's last row is the picture's first");
        assert_eq!(&rgb[12..18], [0, 1, 2, 10, 11, 12]);
        // 1920 by 1080 becomes 480 by 270 (factor 4), each pixel the mean of its block.
        let (width, height) = (1920usize, 1080usize);
        let mut frame = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let at = (y * width + x) * 4;
                // Red rises to the right, green is 200 in the frame's top half (its last rows).
                frame[at] = u8::try_from(x * 255 / (width - 1)).unwrap();
                frame[at + 1] = if y >= height / 2 { 200 } else { 0 };
                frame[at + 2] = 7;
            }
        }
        let (rgb, out_width, out_height) = shrink(&frame, width, height);
        assert_eq!((out_width, out_height, rgb.len()), (480, 270, 480 * 270 * 3));
        assert_eq!(rgb[1], 200, "the top of the picture is the top of the frame");
        assert_eq!(rgb[(269 * 480) * 3 + 1], 0);
        assert!(rgb[0] <= 1 && rgb[479 * 3] >= 254 && rgb[2] == 7, "{} {}", rgb[0], rgb[479 * 3]);
        // 3840 by 2160 (factor 8) and an odd size both stay within the width.
        assert_eq!(shrink(&vec![9u8; 3840 * 2160 * 4], 3840, 2160).1, 480);
        let (rgb, out_width, out_height) = shrink(&vec![9u8; 1366 * 768 * 4], 1366, 768);
        assert_eq!((out_width, out_height), (455, 256));
        assert!(rgb.iter().all(|value| *value == 9));
    }
}
