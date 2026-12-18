use std::{collections::VecDeque, sync::Arc};

use azalea::{
    BlockPos,
    prelude::*,
    registry::builtin::{BlockKind, ItemKind},
};
use parking_lot::Mutex;

use crate::{commands::BotCommand, config::BotConfig};

pub const MAX_COMMAND_QUEUE_LEN: usize = 16;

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
    Follow {
        owner: String,
    },
    Goto {
        target: BlockPos,
    },
    Mine(MineTask),
    Build(BuildTask),
    Work(WorkJob),
    Guard {
        anchor: Option<BlockPos>,
        owner: Option<String>,
        radius: f64,
    },
    Hunt,
    Pickup {
        radius: f64,
    },
}

impl BotMode {
    pub fn label(&self) -> String {
        match self {
            BotMode::Idle => "idle".to_owned(),
            BotMode::Follow { owner } => format!("follow({owner})"),
            BotMode::Goto { target } => format!("goto({},{},{})", target.x, target.y, target.z),
            BotMode::Mine(t) => format!("mine({:?}, rem={:?})", t.block, t.remaining),
            BotMode::Build(b) => format!("build({}/{})", b.index, b.placements.len()),
            BotMode::Work(w) => format!("work({w:?})"),
            BotMode::Guard { radius, .. } => format!("guard(r={radius:.1})"),
            BotMode::Hunt => "hunt".to_owned(),
            BotMode::Pickup { radius } => format!("pickup(r={radius:.1})"),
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
    /// Dirt blocks placed by woodcut while climbing a tall tree, in bottom-up order.
    pub woodcut_pillar: Vec<BlockPos>,
    /// True while combat code is holding a manual walk direction (e.g. creeper kiting).
    pub combat_walking: bool,
    /// Background tasks spawned on Spawn; aborted on disconnect.
    pub worker_tasks: Vec<tokio::task::JoinHandle<()>>,
    // === Stream C: task control, queue, and job summaries ===
    pub paused: bool,
    pub command_queue: VecDeque<BotCommand>,
    pub job_blocks_mined: usize,
    pub job_blocks_placed: usize,
    pub job_blocks_failed: usize,
    pub job_items_deposited: usize,
    pub suppress_queue_after_finish: bool,
    // === Stream A: auto-pickup throttling ===
    pub tick_counter: u64,
    pub last_pickup_tick: u64,
    pub breaks_since_pickup: usize,
    /// True while a low-health retreat is in progress (suppresses repeated chat spam).
    pub retreating: bool,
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
            woodcut_pillar: Vec::new(),
            combat_walking: false,
            worker_tasks: Vec::new(),
            paused: false,
            command_queue: VecDeque::new(),
            job_blocks_mined: 0,
            job_blocks_placed: 0,
            job_blocks_failed: 0,
            job_items_deposited: 0,
            suppress_queue_after_finish: false,
            tick_counter: 0,
            last_pickup_tick: 0,
            breaks_since_pickup: 0,
            retreating: false,
        }
    }

    pub fn effective_dropoff_chest(&self) -> Option<BlockPos> {
        self.dropoff_chest.or(self.home_chest)
    }

    pub fn reset_job_summary(&mut self) {
        self.job_blocks_mined = 0;
        self.job_blocks_placed = 0;
        self.job_blocks_failed = 0;
        self.job_items_deposited = 0;
    }

    pub fn set_mode(&mut self, mode: BotMode) -> u64 {
        self.cancel_generation = self.cancel_generation.wrapping_add(1);
        self.active_status = mode.label();
        self.mode = mode;
        self.restocked_for_gen = None;
        self.work_skipped.clear();
        self.woodcut_pillar.clear();
        self.paused = false;
        self.suppress_queue_after_finish = false;
        self.breaks_since_pickup = 0;
        self.retreating = false;
        self.reset_job_summary();
        self.cancel_generation
    }

    /// Transitions directly from a finished (or stopped) job into auto-dropoff
    /// without resetting job summary counters.
    pub fn transition_to_auto_dropoff(&mut self, suppress_queue_after_finish: bool) -> u64 {
        self.cancel_generation = self.cancel_generation.wrapping_add(1);
        self.mode = BotMode::Work(WorkJob::Deposit);
        self.active_status = "auto-dropoff".to_owned();
        self.restocked_for_gen = None;
        self.work_skipped.clear();
        self.woodcut_pillar.clear();
        self.paused = false;
        self.suppress_queue_after_finish = suppress_queue_after_finish;
        self.cancel_generation
    }

    /// Freezes the current job without overwriting its mode or progress.
    /// Returns `true` if transitioned from running to paused.
    pub fn pause(&mut self) -> bool {
        if self.paused {
            return false;
        }
        let old_gen = self.cancel_generation;
        self.paused = true;
        self.cancel_generation = self.cancel_generation.wrapping_add(1);
        if self.restocked_for_gen == Some(old_gen) {
            self.restocked_for_gen = Some(self.cancel_generation);
        }
        self.active_status = format!("paused({})", self.mode.label());
        true
    }

    /// Resumes a paused job. Returns `true` if transitioned from paused to running.
    pub fn resume(&mut self) -> bool {
        if !self.paused {
            return false;
        }
        let old_gen = self.cancel_generation;
        self.paused = false;
        self.cancel_generation = self.cancel_generation.wrapping_add(1);
        if self.restocked_for_gen == Some(old_gen) {
            self.restocked_for_gen = Some(self.cancel_generation);
        }
        self.active_status = self.mode.label();
        true
    }

    pub fn enqueue_command(&mut self, cmd: BotCommand) -> Result<usize, String> {
        if matches!(cmd, BotCommand::Queue(_)) {
            return Err("Nested !queue commands are not allowed.".to_owned());
        }
        if self.command_queue.len() >= MAX_COMMAND_QUEUE_LEN {
            return Err(format!(
                "Command queue is full (max {MAX_COMMAND_QUEUE_LEN} entries)."
            ));
        }
        self.command_queue.push_back(cmd);
        Ok(self.command_queue.len())
    }

    pub fn pop_queued_command(&mut self) -> Option<BotCommand> {
        self.command_queue.pop_front()
    }

    pub fn clear_command_queue(&mut self) -> usize {
        let len = self.command_queue.len();
        self.command_queue.clear();
        len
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

    #[allow(dead_code)] // Only used by tests; kept as a convenience accessor.
    pub fn is_paused(&self) -> bool {
        self.0.lock().paused
    }

    pub fn is_paused_or_cancelled(&self, expected_gen: u64) -> bool {
        let rt = self.0.lock();
        rt.paused || rt.cancel_generation != expected_gen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::QueueAction;

    #[test]
    fn queue_enforces_cap_16_rejects_nested_and_pops_fifo() {
        let mut rt = BotRuntime::new(BotConfig::default());

        assert!(
            rt.enqueue_command(BotCommand::Queue(QueueAction::List))
                .is_err()
        );

        for i in 0..MAX_COMMAND_QUEUE_LEN {
            let cmd = BotCommand::Goto {
                pos: BlockPos::new(i as i32, 64, 0),
            };
            assert_eq!(rt.enqueue_command(cmd), Ok(i + 1));
        }
        assert!(rt.enqueue_command(BotCommand::Home).is_err());
        assert_eq!(rt.command_queue.len(), MAX_COMMAND_QUEUE_LEN);

        let first = rt.pop_queued_command();
        assert_eq!(
            first,
            Some(BotCommand::Goto {
                pos: BlockPos::new(0, 64, 0)
            })
        );
        let second = rt.pop_queued_command();
        assert_eq!(
            second,
            Some(BotCommand::Goto {
                pos: BlockPos::new(1, 64, 0)
            })
        );

        assert_eq!(rt.clear_command_queue(), MAX_COMMAND_QUEUE_LEN - 2);
        assert!(rt.command_queue.is_empty());
        assert_eq!(rt.pop_queued_command(), None);
    }

    #[test]
    fn pause_and_resume_preserve_task_progress_and_reset_on_new_mode() {
        let state = State::default();
        let gen1 = {
            let mut rt = state.0.lock();
            rt.set_mode(BotMode::Build(BuildTask {
                placements: vec![
                    (
                        BlockPos::new(0, 64, 0),
                        BlockKind::Cobblestone,
                        ItemKind::Cobblestone,
                    ),
                    (
                        BlockPos::new(1, 64, 0),
                        BlockKind::Cobblestone,
                        ItemKind::Cobblestone,
                    ),
                ],
                index: 1,
                failed: 0,
            }))
        };

        {
            let mut rt = state.0.lock();
            rt.job_blocks_placed = 1;
            rt.restocked_for_gen = Some(gen1);
            assert!(rt.pause());
            assert!(!rt.pause()); // already paused
        }

        assert!(state.is_paused());
        assert!(state.is_paused_or_cancelled(gen1));
        // Mode and progress must still be intact.
        {
            let rt = state.0.lock();
            assert_eq!(
                rt.mode,
                BotMode::Build(BuildTask {
                    placements: vec![
                        (
                            BlockPos::new(0, 64, 0),
                            BlockKind::Cobblestone,
                            ItemKind::Cobblestone
                        ),
                        (
                            BlockPos::new(1, 64, 0),
                            BlockKind::Cobblestone,
                            ItemKind::Cobblestone
                        ),
                    ],
                    index: 1,
                    failed: 0,
                })
            );
            assert_eq!(rt.job_blocks_placed, 1);
            assert_eq!(rt.restocked_for_gen, Some(rt.cancel_generation));
        }

        let gen2 = {
            let mut rt = state.0.lock();
            assert!(rt.resume());
            assert!(!rt.resume()); // already running
            rt.cancel_generation
        };
        assert!(!state.is_paused());
        assert!(!state.is_paused_or_cancelled(gen2));

        // Transitioning to auto-dropoff keeps summary counters and clears paused.
        {
            let mut rt = state.0.lock();
            rt.pause();
            rt.transition_to_auto_dropoff(false);
            assert!(!rt.paused);
            assert_eq!(rt.job_blocks_placed, 1);
            assert_eq!(rt.mode, BotMode::Work(WorkJob::Deposit));
        }

        // Starting a brand new job resets paused and summary counters.
        {
            let mut rt = state.0.lock();
            rt.pause();
            rt.set_mode(BotMode::Goto {
                target: BlockPos::new(10, 64, 10),
            });
            assert!(!rt.paused);
            assert_eq!(rt.job_blocks_placed, 0);
            assert_eq!(rt.job_blocks_mined, 0);
            assert_eq!(rt.job_blocks_failed, 0);
            assert_eq!(rt.job_items_deposited, 0);
        }
    }
}
