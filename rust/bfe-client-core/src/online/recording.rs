//! Record the accepted public world state. Personal corrections, credentials
//! and chat never enter the file.
use bfe_presentation::network::Session;
use bfe_sim::wire::{recording::Observed, PositionBounds};
use bfe_storage::replay::{
    stream::{Setup, Stream},
    Header, Source,
};
use std::path::PathBuf;

pub struct Recording {
    dir: PathBuf,
    header: Header,
    setup: Setup,
    world: Observed,
    file: Option<Stream>,
}
impl Recording {
    pub fn new(
        dir: PathBuf,
        selection: &super::selection::Selection,
        info: &super::info::Server,
        bounds: PositionBounds,
    ) -> Self {
        let family = selection.family;
        Self {
            dir,
            header: Header {
                source: Source::Client,
                family: family.as_str().into(),
                map: selection.map.clone(),
                query: bfe_storage::replay::stream::battle_query(&selection.query),
                simulation: info.simulation.clone(),
                protocol: info.protocol as u32,
                fingerprint: info.content.clone(),
                tick_rate: 60,
                setup: serde_json::Value::Null,
            },
            setup: Setup {
                era: selection.era.clone(),
                mode: selection.mode.clone(),
                table: None,
                registry: serde_json::Value::Null,
                scores_only: false,
                show_names: true,
            },
            world: Observed::new(family, bounds),
            file: None,
        }
    }
    pub fn events(&mut self, journal: &super::publications::Publications) -> Result<(), String> {
        use bfe_presentation::network_layout::{net_kind as k, net_record as r};
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        if let Some(tick) = file.last() {
            for f in journal
                .iter()
                .filter(|f| f.row[r::KIND] as u32 == k::COMBAT)
            {
                file.combat(
                    tick,
                    f.row[r::ID] as u32,
                    f.row[r::GENERATION] as u32,
                    f.row[r::TICK] as u32,
                    f.row[r::SCHEMA] as u16,
                    &f.bytes[..f.length],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    /// The battle's registry, with the deployed definitions' paths the server
    /// named beside it (none: the field is left out, as such a server sends it).
    pub fn registry(&mut self, value: &serde_json::Value, deployed: &[String]) {
        self.setup.registry = serde_json::json!({"type":"entity-registry","registry":value});
        if !deployed.is_empty() {
            self.setup.registry["deployed"] = serde_json::json!(deployed);
        }
    }
    pub fn roster(&mut self, roster: &bfe_sim::wire::mission::Roster) {
        use bfe_sim::wire::{mission, revisions};
        self.setup.registry["records"] = serde_json::json!([revisions::record_message(
            revisions::REGISTRY,
            mission::REVISION,
            roster.body()
        )]);
    }
    pub fn records(&mut self, table: String) {
        self.setup.table = Some(table);
    }
    pub fn begin(&mut self, show_names: bool) -> Result<(), String> {
        if self.file.is_none() {
            self.setup.show_names = show_names;
            self.header.setup = serde_json::to_value(&self.setup).map_err(|e| e.to_string())?;
            self.file = Some(Stream::create(&self.dir, &self.header).map_err(|e| e.to_string())?);
        }
        Ok(())
    }
    pub fn sample(&mut self, session: &Session) -> Result<(), String> {
        let (Some(file), Some(frame)) = (&mut self.file, session.recorded_snapshot()) else {
            return Ok(());
        };
        let tick = frame.tick();
        if file.last().is_some_and(|at| tick <= at) {
            return Ok(());
        }
        let parts = self.world.encode(frame, file.needs_key(tick))?;
        file.frame(tick, parts).map_err(|e| e.to_string())
    }
}

pub struct Scores {
    file: Stream,
    scratch: Vec<u8>,
}
impl Scores {
    pub fn create(
        dir: &std::path::Path,
        selection: &super::selection::Selection,
        info: &super::info::Server,
    ) -> Result<Self, String> {
        let header = Header {
            source: Source::Client,
            family: selection.family.as_str().into(),
            map: selection.map.clone(),
            query: bfe_storage::replay::stream::battle_query(&selection.query),
            simulation: info.simulation.clone(),
            protocol: info.protocol as u32,
            fingerprint: String::new(),
            tick_rate: 60,
            setup: serde_json::to_value(Setup {
                era: selection.era.clone(),
                mode: selection.mode.clone(),
                table: None,
                registry: serde_json::Value::Null,
                scores_only: true,
                show_names: true,
            })
            .map_err(|e| e.to_string())?,
        };
        Ok(Self {
            file: Stream::create(dir, &header).map_err(|e| e.to_string())?,
            scratch: Vec::with_capacity(65536),
        })
    }
    pub fn board(&mut self, board: &super::lobby::Board) -> Result<(), String> {
        if self.file.last() == Some(board.tick) {
            return Ok(());
        }
        self.scratch.clear();
        serde_json::to_writer(&mut self.scratch, board).map_err(|e| e.to_string())?;
        self.file
            .scores(board.tick, &self.scratch)
            .map_err(|e| e.to_string())
    }
}
