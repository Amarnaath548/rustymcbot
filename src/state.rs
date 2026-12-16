use std::sync::Arc;

use azalea::{
    BlockPos,
    prelude::*,
    registry::builtin::{BlockKind, ItemKind},
};
use parking_lot::Mutex;

use crate::config::BotConfig;

#[derive(Debug, Clone, PartialEq)]
pub struct MineTask {
    pub block: BlockKind,
    pub remaining: Option<usize>,
    pub exact_pos: Option<BlockPos>,
    pub skipped_positions: Vec<BlockPos>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuildTask {
    pub placements: Vec<(BlockPos, BlockKind, ItemKind)>,
    pub index: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WorkJob {
    Woodcut { replant: bool },
    Quarry { min: BlockPos, max: BlockPos },
    Farm,
    Deposit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BotMode {
    Idle,
    Follow { owner: String },
    Mine(MineTask),
    Build(BuildTask),
    Work(WorkJob),
    Guard { anchor: Option<BlockPos>, owner: Option<String>, radius: f64 },
    Hunt,
}

impl BotMode {
    pub fn label(&self) -> String {
        match self {
            BotMode::Idle => "idle".to_owned(),
            BotMode::Follow { owner } => format!("follow({owner})"),
            BotMode::Mine(t) => format!("mine({:?}, rem={:?})", t.block, t.remaining),
            BotMode::Build(b) => format!("build({}/{})", b.index, b.placements.len()),
            BotMode::Work(w) => format!("work({w:?})"),
            BotMode::Guard { radius, .. } => format!("guard(r={radius:.1})"),
            BotMode::Hunt => "hunt".to_owned(),
        }
    }
}

#[derive(Debug)]
pub struct BotRuntime {
    pub config: BotConfig,
    pub mode: BotMode,
    pub self_defense: bool,
    pub auto_equip: bool,
    pub auto_sleep: bool,
    pub bed_pos: Option<BlockPos>,
    pub supply_chest: Option<BlockPos>,
    pub dropoff_chest: Option<BlockPos>,
    pub home_chest: Option<BlockPos>,
    pub world_time_ticks: Option<u64>,
    pub is_raining: bool,
    pub is_thundering: bool,
    pub sleep_requested: bool,
    pub last_sleep_attempt_tick: u64,
    pub restocked_for_gen: Option<u64>,
    pub log_file_path: Option<String>,
    pub cancel_generation: u64,
    pub worker_started: bool,
    pub active_status: String,
    pub force_equip_requested: bool,
    pub force_eat_requested: bool,
    /// Positions a work job (woodcut/quarry/farm) gave up on; cleared on every mode change.
    pub work_skipped: Vec<BlockPos>,
    /// True while combat code is holding a manual walk direction (e.g. creeper kiting).
    pub combat_walking: bool,
    /// Background tasks spawned on Spawn; aborted on disconnect.
    pub worker_tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl BotRuntime {
    pub fn new(config: BotConfig) -> Self {
        let self_defense = config.behavior.self_defense;
        let auto_equip = config.behavior.auto_equip;
        let auto_sleep = config.stations.auto_sleep;
        let bed_pos = config.stations.bed_pos();
        let supply_chest = config.stations.supply_pos();
        let dropoff_chest = config.stations.dropoff_pos();
        Self {
            config,
            mode: BotMode::Idle,
            self_defense,
            auto_equip,
            auto_sleep,
            bed_pos,
            supply_chest,
            dropoff_chest,
            home_chest: dropoff_chest,
            world_time_ticks: None,
            is_raining: false,
            is_thundering: false,
            sleep_requested: false,
            last_sleep_attempt_tick: 0,
            restocked_for_gen: None,
            log_file_path: None,
            cancel_generation: 0,
            worker_started: false,
            active_status: "initializing".to_owned(),
            force_equip_requested: false,
            force_eat_requested: false,
            work_skipped: Vec::new(),
            combat_walking: false,
            worker_tasks: Vec::new(),
        }
    }

    pub fn effective_dropoff_chest(&self) -> Option<BlockPos> {
        self.dropoff_chest.or(self.home_chest)
    }

    pub fn set_mode(&mut self, mode: BotMode) -> u64 {
        self.cancel_generation = self.cancel_generation.wrapping_add(1);
        self.active_status = mode.label();
        self.mode = mode;
        self.restocked_for_gen = None;
        self.work_skipped.clear();
        self.cancel_generation
    }

    pub fn stop(&mut self) -> u64 {
        self.set_mode(BotMode::Idle)
    }
}

#[derive(Clone, Component)]
pub struct State(pub Arc<Mutex<BotRuntime>>);

impl Default for State {
    fn default() -> Self {
        Self::new(BotConfig::default())
    }
}

impl State {
    pub fn new(config: BotConfig) -> Self {
        Self(Arc::new(Mutex::new(BotRuntime::new(config))))
    }

    pub fn is_cancelled(&self, expected_gen: u64) -> bool {
        self.0.lock().cancel_generation != expected_gen
    }
}
