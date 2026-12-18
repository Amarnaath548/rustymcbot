mod building;
mod combat;
mod commands;
mod config;
mod equipment;
mod mining;
mod movement;
mod perception;
mod pickup;
mod setup;
mod state;
mod work;

use std::{
    fs::{File, OpenOptions},
    io::{self, IsTerminal, Write},
    path::Path,
    sync::{
        Arc, OnceLock,
        mpsc::{self, SyncSender},
    },
    time::Duration,
};

// MinGW-w64 UCRT headers (GCC 16) inline `nanosleep` to `nanosleep64`, while
// Rust's x86_64-pc-windows-gnu self-contained `libpthread.a` only exports `nanosleep`.
#[cfg(all(target_os = "windows", target_env = "gnu"))]
#[repr(C)]
pub struct Timespec64 {
    tv_sec: i64,
    tv_nsec: std::ffi::c_long,
}

/// MinGW-w64 UCRT shim for `nanosleep64`.
///
/// # Safety
/// `req` must be a valid non-null pointer to `Timespec64` (or null, which returns `-1`),
/// and `rem` must be either null or a valid writable pointer to `Timespec64`.
#[cfg(all(target_os = "windows", target_env = "gnu"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nanosleep64(
    req: *const Timespec64,
    rem: *mut Timespec64,
) -> std::ffi::c_int {
    if req.is_null() {
        return -1;
    }
    let ts = unsafe { &*req };
    if ts.tv_sec < 0 || ts.tv_nsec < 0 || ts.tv_nsec >= 1_000_000_000 {
        return -1;
    }
    std::thread::sleep(Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32));
    if !rem.is_null() {
        unsafe {
            (*rem).tv_sec = 0;
            (*rem).tv_nsec = 0;
        }
    }
    0
}

use azalea::{
    BlockPos, Client, ClientBuilder, Event,
    app::{App, Plugin},
    block::BlockStates,
    client_inventory::SetSelectedHotbarSlotEvent,
    core::{game_type::GameMode, tick::GameTick},
    ecs::prelude::*,
    entity::{
        ActiveEffects, Attributes, FluidOnEyes, Physics, inventory::Inventory,
        mining::get_mine_progress,
    },
    local_player::WorldHolder,
    mining::{MineBlockPos, MineItem, MineProgress, Mining, MiningSystems, StartMiningBlockEvent},
    pathfinder::{PathfinderClientExt, PathfinderSystems},
    prelude::*,
    protocol::packets::game::{ClientboundGamePacket, c_game_event::EventType},
    registry::{builtin::BlockKind, data::WorldClock, tags::blocks::BEDS},
};
use parking_lot::Mutex;
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing::{error, info, warn};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    commands::{
        BotCommand, FightSetting, QueueAction, WorkSpec, format_inventory_chunks, parse_command,
    },
    config::{AuthMode, BotConfig},
    state::{BotMode, BuildTask, MineTask, State, WorkJob},
};

const CONFIG_PATH: &str = "config.toml";
const STDOUT_LOG_QUEUE_CAPACITY: usize = 1024;

/// Disables Windows Console Host QuickEdit mode on stdin so clicking inside a
/// PowerShell/CMD window does not pause stdout and starve the bot's event loop.
#[cfg(windows)]
fn disable_windows_quick_edit() {
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;
    const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;

    unsafe extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> *mut std::ffi::c_void;
        fn GetConsoleMode(hConsoleHandle: *mut std::ffi::c_void, lpMode: *mut u32) -> i32;
        fn SetConsoleMode(hConsoleHandle: *mut std::ffi::c_void, dwMode: u32) -> i32;
    }

    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        let invalid = (-1isize) as *mut std::ffi::c_void;
        if handle.is_null() || handle == invalid {
            return;
        }
        let mut mode: u32 = 0;
        if GetConsoleMode(handle, &mut mode) != 0 {
            let new_mode = (mode & !ENABLE_QUICK_EDIT_MODE) | ENABLE_EXTENDED_FLAGS;
            if new_mode != mode {
                let _ = SetConsoleMode(handle, new_mode);
            }
        }
    }
}

#[cfg(not(windows))]
fn disable_windows_quick_edit() {}

#[derive(Clone)]
struct NonBlockingWriter {
    tx: SyncSender<Vec<u8>>,
}

impl NonBlockingWriter {
    fn spawn<W: Write + Send + 'static>(mut writer: W, capacity: usize) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(capacity);
        let _ = std::thread::Builder::new()
            .name("stdout-logger".to_owned())
            .spawn(move || {
                while let Ok(chunk) = rx.recv() {
                    if writer.write_all(&chunk).is_err() {
                        break;
                    }
                    let _ = writer.flush();
                }
            });
        Self { tx }
    }
}

struct NonBlockingWriterGuard {
    tx: SyncSender<Vec<u8>>,
    buf: Vec<u8>,
}

impl NonBlockingWriterGuard {
    fn send_pending(&mut self) {
        if !self.buf.is_empty() {
            let _ = self.tx.try_send(std::mem::take(&mut self.buf));
        }
    }
}

impl Write for NonBlockingWriterGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_pending();
        Ok(())
    }
}

impl Drop for NonBlockingWriterGuard {
    fn drop(&mut self) {
        self.send_pending();
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for NonBlockingWriter {
    type Writer = NonBlockingWriterGuard;

    fn make_writer(&'a self) -> Self::Writer {
        NonBlockingWriterGuard {
            tx: self.tx.clone(),
            buf: Vec::with_capacity(128),
        }
    }
}

#[derive(Clone)]
struct SharedLogFile(Arc<Mutex<File>>);

impl Write for SharedLogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedLogFile {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn init_logging(config: &BotConfig) -> Option<String> {
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    let mut log_path_str = None;
    let file_writer = if config.logging.enabled {
        let dir = Path::new(&config.logging.dir);
        if std::fs::create_dir_all(dir).is_ok() {
            let filename = format!(
                "mc26_bot_{}.log",
                chrono::Local::now().format("%Y%m%d_%H%M%S")
            );
            let full_path = dir.join(&filename);
            if let Ok(file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&full_path)
            {
                log_path_str = Some(full_path.to_string_lossy().into_owned());
                Some(SharedLogFile(Arc::new(Mutex::new(file))))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    // Offload stdout writes to a dedicated thread with a bounded queue so a
    // paused console can never stall the async runtime or block file logging.
    let stdout_writer = NonBlockingWriter::spawn(io::stdout(), STDOUT_LOG_QUEUE_CAPACITY);
    let stdout_layer = tracing_subscriber::fmt::layer().with_writer(stdout_writer);
    let file_layer = file_writer.map(|w| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(w)
    });

    tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer)
        .with(stdout_layer)
        .init();

    log_path_str
}

/// Loads `config.toml`, or walks a first-time user through creating it when it is
/// missing and we are attached to a terminal. Non-interactive runs fall back to defaults.
fn load_or_first_run(path: &Path) -> eyre::Result<BotConfig> {
    if !path.exists() && io::stdin().is_terminal() {
        let cfg = setup::run_interactive()?;
        match cfg.save(path) {
            Ok(()) => println!("\nSaved settings to {}.\n", path.display()),
            Err(err) => eprintln!(
                "\nCould not save {}: {err:?}\nContinuing with these settings for this run.\n",
                path.display()
            ),
        }
        return Ok(cfg);
    }
    BotConfig::load_or_default(path)
}

#[tokio::main]
async fn main() -> AppExit {
    disable_windows_quick_edit();

    let cfg_path = Path::new(CONFIG_PATH);
    let config = match load_or_first_run(cfg_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("Failed to load config.toml: {err:?}");
            return AppExit::from_code(1);
        }
    };

    let log_file_path = init_logging(&config);
    if let Some(path) = &log_file_path {
        info!("Saving session logs to {path}");
    }

    let account = match config.connection.auth_mode {
        AuthMode::Offline => Account::offline(&config.connection.bot_username),
        AuthMode::Microsoft => {
            let key = if config.connection.microsoft_email.trim().is_empty() {
                config.connection.bot_username.as_str()
            } else {
                config.connection.microsoft_email.as_str()
            };
            match Account::microsoft(key).await {
                Ok(acc) => acc,
                Err(err) => {
                    error!("Microsoft auth failed: {err:?}");
                    return AppExit::from_code(1);
                }
            }
        }
    };

    let server = config.connection.server.clone();
    let auto_reconnect = config.connection.auto_reconnect;
    let reconnect_delay = Duration::from_secs(config.connection.reconnect_delay_secs.max(1));
    let state = State::new(config);
    state.0.lock().log_file_path = log_file_path;

    let stdin_state = state.clone();
    tokio::spawn(async move {
        run_stdin_loop(stdin_state).await;
    });

    loop {
        info!("Connecting to Minecraft 26.3 server {server}...");
        let exit = ClientBuilder::new()
            .add_plugins(AutoToolFixPlugin)
            .set_handler(handle_event)
            .set_state(state.clone())
            .start(account.clone(), server.clone())
            .await;

        if !auto_reconnect {
            return exit;
        }
        warn!(
            "Connection ended ({exit:?}); reconnecting in {}s...",
            reconnect_delay.as_secs()
        );
        reset_session(&state);
        tokio::time::sleep(reconnect_delay).await;
    }
}

struct AutoToolFixPlugin;

impl Plugin for AutoToolFixPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            GameTick,
            (
                fix_pathfinder_mining_tool.after(PathfinderSystems),
                fix_azalea_mine_progress.before(MiningSystems),
            ),
        );
    }
}

#[allow(clippy::type_complexity)]
fn fix_azalea_mine_progress(
    mut query: Query<(
        &WorldHolder,
        &GameMode,
        &Inventory,
        &MineBlockPos,
        &MineItem,
        &ActiveEffects,
        &FluidOnEyes,
        &Physics,
        &Attributes,
        &Mining,
        &mut MineProgress,
    )>,
) {
    for (
        world_holder,
        &game_mode,
        inventory,
        mine_pos,
        mine_item,
        active_effects,
        fluid_on_eyes,
        physics,
        attributes,
        mining,
        mut mine_progress,
    ) in &mut query
    {
        if game_mode == GameMode::Creative {
            continue;
        }
        let is_same = mine_pos.0 == Some(mining.pos) && inventory.held_item() == &**mine_item;
        if !mining.force && !is_same {
            continue;
        }
        let Some(block_state) = world_holder.shared.read().get_block_state(mining.pos) else {
            continue;
        };
        if block_state.is_air() {
            continue;
        }
        let trait_block = block_state.to_trait();
        let azalea_prog = get_mine_progress(
            trait_block,
            mine_item,
            fluid_on_eyes,
            physics,
            attributes,
            active_effects,
        );
        let vanilla_prog = equipment::vanilla_mine_progress(
            trait_block,
            mine_item,
            fluid_on_eyes,
            physics,
            attributes,
            active_effects,
        );
        let delta = (vanilla_prog - azalea_prog).max(0.0);
        if delta > 0.0 {
            mine_progress.0 += delta;
        }
    }
}

fn fix_pathfinder_mining_tool(
    mut commands: Commands,
    mut start_mining_events: MessageReader<StartMiningBlockEvent>,
    query: Query<(&Inventory, &WorldHolder)>,
) {
    for event in start_mining_events.read() {
        if let Ok((inventory, world_holder)) = query.get(event.entity)
            && let Some(block_state) = world_holder.shared.read().get_block_state(event.position)
        {
            let best_slot = equipment::best_hotbar_tool_slot(
                &inventory.inventory_menu,
                block_state,
                inventory.selected_hotbar_slot,
            );
            if best_slot != inventory.selected_hotbar_slot {
                commands.trigger(SetSelectedHotbarSlotEvent {
                    entity: event.entity,
                    slot: best_slot,
                });
            }
        }
    }
}

async fn handle_event(bot: Client, event: Event, state: State) -> eyre::Result<()> {
    match event {
        Event::Spawn => {
            let should_spawn_workers = {
                let mut rt = state.0.lock();
                if rt.worker_started {
                    false
                } else {
                    rt.worker_started = true;
                    rt.active_status = "ready".to_owned();
                    true
                }
            };

            if should_spawn_workers {
                let players: Vec<String> = bot
                    .tab_list()
                    .map(|tl| tl.values().map(|p| p.profile.name.clone()).collect())
                    .unwrap_or_default();
                let trusted = state.0.lock().config.owners.trusted.clone();
                info!(
                    "Bot '{}' spawned! Online players={:?}, trusted_owners={:?}",
                    bot.username(),
                    players,
                    trusted
                );
                *active_console_bot().lock() = Some(bot.clone());
                let brain_bot = bot.clone();
                let brain_state = state.clone();
                let brain_task = tokio::spawn(async move {
                    work::run_bot_brain(brain_bot, brain_state).await;
                });
                state.0.lock().worker_tasks.push(brain_task);
            }
        }
        Event::Chat(packet) => {
            let sender = packet.sender().or_else(|| {
                let uuid = packet.sender_uuid()?;
                bot.tab_list()
                    .ok()?
                    .get(&uuid)
                    .map(|info| info.profile.name.clone())
            });
            let content = packet.content();
            let raw_message = packet.message().to_string();

            let Some(sender) = sender else {
                tracing::debug!("[chat] ignoring system/unattributed message: {raw_message:?}");
                return Ok(());
            };
            if sender.eq_ignore_ascii_case(&bot.username()) {
                return Ok(());
            }

            let (is_trusted, prefix, trusted_list) = {
                let rt = state.0.lock();
                (
                    rt.config.is_trusted_owner(&sender),
                    rt.config.owners.command_prefix.clone(),
                    rt.config.owners.trusted.clone(),
                )
            };

            info!("[chat] <{sender}> {content}");

            if !is_trusted {
                tracing::debug!(
                    "Ignoring chat from untrusted sender '{sender}' (trusted={trusted_list:?}). Update config.toml if this is you."
                );
                return Ok(());
            }

            // In chat, commands require the prefix so normal conversation ("stop that creeper",
            // "come on") isn't executed. Bare commands remain available from the console.
            let require_prefix = !prefix.is_empty();
            if let Some(parsed) = parse_command(&content, &prefix, require_prefix) {
                match parsed {
                    Ok(cmd) => apply_command(&bot, &state, Some(&sender), cmd, true),
                    Err(msg) => reply(&bot, true, &msg),
                }
            }
        }
        Event::Packet(packet) => match packet.as_ref() {
            ClientboundGamePacket::SetTime(p) => {
                if let Some(clock) = p
                    .clock_updates
                    .get(&WorldClock::Overworld)
                    .or_else(|| p.clock_updates.values().next())
                {
                    state.0.lock().world_time_ticks = Some(clock.total_ticks);
                }
            }
            ClientboundGamePacket::GameEvent(g) => {
                let mut rt = state.0.lock();
                match g.event {
                    EventType::StartRaining => rt.is_raining = true,
                    EventType::StopRaining => {
                        rt.is_raining = false;
                        rt.is_thundering = false;
                    }
                    EventType::RainLevelChange => rt.is_raining = g.param > 0.2,
                    EventType::ThunderLevelChange => rt.is_thundering = g.param > 0.2,
                    _ => {}
                }
            }
            _ => {}
        },
        Event::Death(_) => {
            warn!("Bot died; clearing active task.");
            bot.stop_pathfinding();
            mining::stop_mining(&bot);
            let mut rt = state.0.lock();
            rt.clear_command_queue();
            rt.stop();
        }
        Event::Disconnect(reason) => {
            warn!("Disconnected: {reason:?}");
            reset_session(&state);
        }
        Event::ConnectionFailed(err) => {
            error!("Connection failed: {err:?}");
        }
        _ => {}
    }

    Ok(())
}

fn active_console_bot() -> &'static Mutex<Option<Client>> {
    static ACTIVE_BOT: OnceLock<Mutex<Option<Client>>> = OnceLock::new();
    ACTIVE_BOT.get_or_init(|| Mutex::new(None))
}

/// Stops background tasks and clears the active job so a fresh connection starts clean.
fn reset_session(state: &State) {
    *active_console_bot().lock() = None;
    let mut rt = state.0.lock();
    for task in rt.worker_tasks.drain(..) {
        task.abort();
    }
    rt.worker_started = false;
    rt.combat_walking = false;
    rt.clear_command_queue();
    rt.stop();
}

async fn run_stdin_loop(state: State) {
    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    info!(
        "Console ready. Type 'help' or commands like 'follow Player', 'mine oak_log 8', 'equip'."
    );
    while let Ok(Some(line)) = lines.next_line().await {
        let Some(bot) = active_console_bot().lock().clone() else {
            println!("[cmd] Bot is not currently connected.");
            continue;
        };
        let prefix = state.0.lock().config.owners.command_prefix.clone();
        if let Some(parsed) = parse_command(&line, &prefix, false) {
            match parsed {
                Ok(cmd) => apply_command(&bot, &state, None, cmd, false),
                Err(msg) => println!("[cmd error] {msg}"),
            }
        }
    }
}

fn reply(bot: &Client, in_chat: bool, msg: &str) {
    info!("{msg}");
    if in_chat {
        bot.chat(msg);
    }
}

pub(crate) fn apply_command(
    bot: &Client,
    state: &State,
    sender: Option<&str>,
    cmd: BotCommand,
    in_chat: bool,
) {
    match cmd {
        BotCommand::Follow { target } => {
            let owner = target
                .or_else(|| sender.map(ToOwned::to_owned))
                .or_else(|| state.0.lock().config.owners.trusted.first().cloned());
            match owner {
                Some(name) => {
                    bot.stop_pathfinding();
                    mining::stop_mining(bot);
                    state.0.lock().set_mode(BotMode::Follow {
                        owner: name.clone(),
                    });
                    reply(bot, in_chat, &format!("Following {name}."));
                }
                None => reply(bot, in_chat, "No target player specified."),
            }
        }
        BotCommand::Come => {
            let target = sender
                .map(ToOwned::to_owned)
                .or_else(|| state.0.lock().config.owners.trusted.first().cloned());
            if let Some(name) = target
                && let Some((_, pos)) = perception::find_player_by_name(bot, &name)
            {
                bot.stop_pathfinding();
                mining::stop_mining(bot);
                state.0.lock().stop();
                bot.start_goto(azalea::pathfinder::goals::RadiusGoal::new(pos, 2.0));
                reply(bot, in_chat, &format!("Coming to {name}."));
            } else {
                reply(bot, in_chat, "Could not locate owner nearby.");
            }
        }
        BotCommand::Stay => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            state.0.lock().stop();
            reply(bot, in_chat, "Staying put.");
        }
        BotCommand::Stop => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            let should_auto_dropoff = {
                let rt = state.0.lock();
                let active_task = matches!(
                    rt.mode,
                    BotMode::Mine(_)
                        | BotMode::Build(_)
                        | BotMode::Work(
                            WorkJob::Woodcut { .. } | WorkJob::Quarry { .. } | WorkJob::Farm
                        )
                        | BotMode::Hunt
                        | BotMode::Pickup { .. }
                );
                active_task
                    && rt.config.stations.auto_dropoff
                    && rt.effective_dropoff_chest().is_some()
                    && equipment::has_depositable_items(bot)
            };
            if should_auto_dropoff {
                state.0.lock().transition_to_auto_dropoff(true);
                reply(
                    bot,
                    in_chat,
                    "Task stopped; placing items into drop-off chest. (Send !stop again to cancel.)",
                );
            } else {
                state.0.lock().stop();
                reply(bot, in_chat, "Stopped.");
            }
        }
        BotCommand::Goto { pos } => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            state.0.lock().set_mode(BotMode::Goto { target: pos });
            reply(
                bot,
                in_chat,
                &format!("Navigating to ({}, {}, {}).", pos.x, pos.y, pos.z),
            );
        }
        BotCommand::Home => {
            let home = state.0.lock().effective_dropoff_chest();
            match home {
                Some(pos) => {
                    bot.stop_pathfinding();
                    mining::stop_mining(bot);
                    state.0.lock().set_mode(BotMode::Goto { target: pos });
                    reply(
                        bot,
                        in_chat,
                        &format!("Returning home to ({}, {}, {}).", pos.x, pos.y, pos.z),
                    );
                }
                None => reply(
                    bot,
                    in_chat,
                    "No drop-off / home chest set. Use !sethome or !setdropoff near a chest.",
                ),
            }
        }
        BotCommand::Pause => {
            let (was_idle, changed, mode_label) = {
                let mut rt = state.0.lock();
                if matches!(rt.mode, BotMode::Idle) {
                    (true, false, String::new())
                } else {
                    let label = rt.mode.label();
                    (false, rt.pause(), label)
                }
            };
            if was_idle {
                reply(bot, in_chat, "No active task to pause.");
            } else if changed {
                bot.stop_pathfinding();
                mining::stop_mining(bot);
                reply(
                    bot,
                    in_chat,
                    &format!("Paused ({mode_label}). Use !resume to continue."),
                );
            } else {
                reply(bot, in_chat, "Already paused.");
            }
        }
        BotCommand::Resume => {
            let (changed, mode_label) = {
                let mut rt = state.0.lock();
                let label = rt.mode.label();
                (rt.resume(), label)
            };
            if changed {
                reply(bot, in_chat, &format!("Resumed ({mode_label})."));
            } else {
                reply(bot, in_chat, "Nothing is paused.");
            }
        }
        BotCommand::Mine { block, count } => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            state.0.lock().set_mode(BotMode::Mine(MineTask {
                block,
                remaining: count,
                exact_pos: None,
                skipped_positions: Vec::new(),
            }));
            reply(bot, in_chat, &format!("Mining {block:?} ({count:?})."));
        }
        BotCommand::MineAt { pos } => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            state.0.lock().set_mode(BotMode::Mine(MineTask {
                block: BlockKind::Air,
                remaining: Some(1),
                exact_pos: Some(pos),
                skipped_positions: Vec::new(),
            }));
            reply(bot, in_chat, &format!("Mining block at {pos:?}."));
        }
        BotCommand::Build(spec) => {
            let Ok(bot_vec) = bot.position() else {
                reply(bot, in_chat, "Position unavailable yet.");
                return;
            };
            let bot_block: BlockPos = bot_vec.into();
            match building::generate_placements(&spec, bot_block) {
                Ok(placements) => {
                    let count = placements.len();
                    bot.stop_pathfinding();
                    mining::stop_mining(bot);
                    state.0.lock().set_mode(BotMode::Build(BuildTask {
                        placements,
                        index: 0,
                        failed: 0,
                    }));
                    reply(bot, in_chat, &format!("Building {count} block(s)."));
                }
                Err(err) => reply(bot, in_chat, &format!("Build error: {err}")),
            }
        }
        BotCommand::Work(spec) => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            match spec {
                WorkSpec::Woodcut { replant } => {
                    state
                        .0
                        .lock()
                        .set_mode(BotMode::Work(WorkJob::Woodcut { replant }));
                    reply(bot, in_chat, "Starting woodcutting job.");
                }
                WorkSpec::QuarryRadius { radius, depth } => {
                    let Ok(bot_vec) = bot.position() else {
                        return;
                    };
                    let c: BlockPos = bot_vec.into();
                    let min = BlockPos::new(c.x - radius, c.y - depth, c.z - radius);
                    let max = BlockPos::new(c.x + radius, c.y - 1, c.z + radius);
                    state
                        .0
                        .lock()
                        .set_mode(BotMode::Work(WorkJob::Quarry { min, max }));
                    reply(bot, in_chat, &format!("Starting quarry {min:?}..{max:?}."));
                }
                WorkSpec::QuarryBox { min, max } => {
                    state
                        .0
                        .lock()
                        .set_mode(BotMode::Work(WorkJob::Quarry { min, max }));
                    reply(bot, in_chat, &format!("Starting quarry {min:?}..{max:?}."));
                }
                WorkSpec::Farm => {
                    state.0.lock().set_mode(BotMode::Work(WorkJob::Farm));
                    reply(bot, in_chat, "Starting farming job.");
                }
                WorkSpec::Deposit => {
                    state.0.lock().set_mode(BotMode::Work(WorkJob::Deposit));
                    reply(bot, in_chat, "Depositing items into chest.");
                }
                WorkSpec::Guard { radius } => {
                    let r = radius.unwrap_or_else(|| state.0.lock().config.behavior.guard_radius);
                    let anchor = bot.position().ok().map(BlockPos::from);
                    let owner = sender.map(ToOwned::to_owned);
                    state.0.lock().set_mode(BotMode::Guard {
                        anchor,
                        owner,
                        radius: r,
                    });
                    reply(bot, in_chat, &format!("Guarding radius {r:.1}."));
                }
            }
        }
        BotCommand::Equip => {
            state.0.lock().force_equip_requested = true;
            reply(
                bot,
                in_chat,
                "Equipping best armor, shield, weapon, and tools.",
            );
        }
        BotCommand::Eat => {
            state.0.lock().force_eat_requested = true;
            reply(bot, in_chat, "Eating food.");
        }
        BotCommand::Fight(setting) => match setting {
            FightSetting::On => {
                state.0.lock().self_defense = true;
                reply(bot, in_chat, "Self-defense enabled.");
            }
            FightSetting::Off => {
                let mut rt = state.0.lock();
                rt.self_defense = false;
                if matches!(rt.mode, BotMode::Hunt | BotMode::Guard { .. }) {
                    rt.stop();
                }
                reply(bot, in_chat, "Combat disabled.");
            }
            FightSetting::Hunt => {
                bot.stop_pathfinding();
                mining::stop_mining(bot);
                let mut rt = state.0.lock();
                rt.self_defense = true;
                rt.set_mode(BotMode::Hunt);
                reply(bot, in_chat, "Hunting nearby monsters.");
            }
        },
        BotCommand::SetHome => {
            let chest = resolve_nearby_chest(bot, sender, None);
            {
                let mut rt = state.0.lock();
                rt.home_chest = chest;
                rt.dropoff_chest = chest;
                rt.config.stations.dropoff_chest = chest.map(|p| [p.x, p.y, p.z]);
                if let Err(err) = rt.config.save(Path::new(CONFIG_PATH)) {
                    warn!("Failed to persist config.toml: {err:?}");
                }
            }
            match chest {
                Some(p) => reply(
                    bot,
                    in_chat,
                    &format!("Drop-off / home chest saved at {p:?}."),
                ),
                None => reply(bot, in_chat, "No chest found nearby."),
            }
        }
        BotCommand::SetBed { pos } => {
            let bed = resolve_nearby_bed(bot, sender, pos);
            {
                let mut rt = state.0.lock();
                rt.bed_pos = bed;
                rt.config.stations.bed = bed.map(|p| [p.x, p.y, p.z]);
                if let Err(err) = rt.config.save(Path::new(CONFIG_PATH)) {
                    warn!("Failed to persist config.toml: {err:?}");
                }
            }
            match bed {
                Some(p) => reply(bot, in_chat, &format!("Designated bed saved at {p:?}.")),
                None => reply(
                    bot,
                    in_chat,
                    "No bed found nearby. Stand near a bed or pass x y z.",
                ),
            }
        }
        BotCommand::Sleep => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            state.0.lock().sleep_requested = true;
            reply(bot, in_chat, "Going to sleep in designated bed.");
        }
        BotCommand::AutoSleep { enabled } => {
            {
                let mut rt = state.0.lock();
                rt.auto_sleep = enabled;
                rt.config.stations.auto_sleep = enabled;
                if let Err(err) = rt.config.save(Path::new(CONFIG_PATH)) {
                    warn!("Failed to persist config.toml: {err:?}");
                }
            }
            reply(
                bot,
                in_chat,
                if enabled {
                    "Auto-sleep enabled."
                } else {
                    "Auto-sleep disabled."
                },
            );
        }
        BotCommand::SetSupply { pos } => {
            let chest = resolve_nearby_chest(bot, sender, pos);
            {
                let mut rt = state.0.lock();
                rt.supply_chest = chest;
                rt.config.stations.supply_chest = chest.map(|p| [p.x, p.y, p.z]);
                if let Err(err) = rt.config.save(Path::new(CONFIG_PATH)) {
                    warn!("Failed to persist config.toml: {err:?}");
                }
            }
            match chest {
                Some(p) => reply(bot, in_chat, &format!("Supply chest saved at {p:?}.")),
                None => reply(
                    bot,
                    in_chat,
                    "No chest found nearby. Stand near it or pass x y z.",
                ),
            }
        }
        BotCommand::SetDropoff { pos } => {
            let chest = resolve_nearby_chest(bot, sender, pos);
            {
                let mut rt = state.0.lock();
                rt.dropoff_chest = chest;
                rt.home_chest = chest;
                rt.config.stations.dropoff_chest = chest.map(|p| [p.x, p.y, p.z]);
                if let Err(err) = rt.config.save(Path::new(CONFIG_PATH)) {
                    warn!("Failed to persist config.toml: {err:?}");
                }
            }
            match chest {
                Some(p) => reply(bot, in_chat, &format!("Drop-off chest saved at {p:?}.")),
                None => reply(
                    bot,
                    in_chat,
                    "No chest found nearby. Stand near it or pass x y z.",
                ),
            }
        }
        BotCommand::Restock => {
            let supply_pos = state.0.lock().supply_chest;
            let Some(chest_pos) = supply_pos else {
                reply(
                    bot,
                    in_chat,
                    "No supply chest set. Use !setsupply near a chest.",
                );
                return;
            };
            let restock_bot = bot.clone();
            let restock_state = state.clone();
            let expected_gen = state.0.lock().cancel_generation;
            tokio::spawn(async move {
                let needs = vec![
                    equipment::SupplyNeed::Weapon,
                    equipment::SupplyNeed::Food,
                    equipment::SupplyNeed::Shield,
                    equipment::SupplyNeed::ToolCategory(equipment::ToolCategory::Pickaxe),
                    equipment::SupplyNeed::ToolCategory(equipment::ToolCategory::Axe),
                    equipment::SupplyNeed::ToolCategory(equipment::ToolCategory::Shovel),
                ];
                match equipment::restock_from_chest(
                    &restock_bot,
                    chest_pos,
                    &needs,
                    &restock_state,
                    expected_gen,
                )
                .await
                {
                    Ok(n) => {
                        restock_bot.chat(format!("Restocked {n} item stack(s) from supply chest."))
                    }
                    Err(e) => warn!("Restock failed: {e:?}"),
                }
            });
            reply(bot, in_chat, "Restocking gear and food from supply chest.");
        }
        BotCommand::Deposit => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            state.0.lock().set_mode(BotMode::Work(WorkJob::Deposit));
            reply(bot, in_chat, "Depositing items into drop-off chest.");
        }
        BotCommand::Queue(action) => match action {
            QueueAction::Add(sub) => {
                let res = state.0.lock().enqueue_command((*sub).clone());
                match res {
                    Ok(len) => {
                        let note = if sub.never_finishes() {
                            " (never ends; later entries wait for !queue skip)"
                        } else {
                            ""
                        };
                        reply(
                            bot,
                            in_chat,
                            &format!(
                                "Queued ({len}/{}): {}{note}",
                                state::MAX_COMMAND_QUEUE_LEN,
                                sub.summary()
                            ),
                        );
                    }
                    Err(err) => reply(bot, in_chat, &err),
                }
            }
            QueueAction::List => {
                let entries: Vec<String> = {
                    let rt = state.0.lock();
                    rt.command_queue
                        .iter()
                        .enumerate()
                        .map(|(i, c)| format!("{}. {}", i + 1, c.summary()))
                        .collect()
                };
                if entries.is_empty() {
                    reply(bot, in_chat, "Command queue is empty.");
                } else {
                    let mut line = format!("Queue ({}): ", entries.len());
                    for entry in entries {
                        if line.len() + entry.len() + 3 > 200 {
                            reply(bot, in_chat, &line);
                            line = format!("Queue (cont): {entry}");
                        } else {
                            if !line.ends_with(": ") {
                                line.push_str(" | ");
                            }
                            line.push_str(&entry);
                        }
                    }
                    if !line.is_empty() {
                        reply(bot, in_chat, &line);
                    }
                }
            }
            QueueAction::Clear => {
                let cleared = state.0.lock().clear_command_queue();
                reply(
                    bot,
                    in_chat,
                    &format!("Cleared {cleared} queued command(s)."),
                );
            }
            QueueAction::Skip => {
                bot.stop_pathfinding();
                mining::stop_mining(bot);
                let next_cmd = {
                    let mut rt = state.0.lock();
                    rt.stop();
                    rt.pop_queued_command()
                };
                match next_cmd {
                    Some(next) => {
                        reply(
                            bot,
                            in_chat,
                            &format!("Skipped current job; starting: {}", next.summary()),
                        );
                        apply_command(bot, state, sender, next, in_chat);
                    }
                    None => reply(bot, in_chat, "Stopped current job; command queue is empty."),
                }
            }
        },
        BotCommand::Inventory => {
            let Ok(menu) = bot.menu() else {
                reply(bot, in_chat, "Inventory unavailable yet.");
                return;
            };
            let slots = menu.slots();
            let main_slice = slots
                .get(equipment::PLAYER_MAIN_START..=equipment::PLAYER_HOTBAR_END)
                .unwrap_or(slots.as_slice());
            let empty_slots = equipment::empty_main_inventory_slots(bot);
            for chunk in format_inventory_chunks(main_slice, empty_slots, 200) {
                reply(bot, in_chat, &chunk);
            }
        }
        BotCommand::Pickup { radius } => {
            bot.stop_pathfinding();
            mining::stop_mining(bot);
            let r = {
                let mut rt = state.0.lock();
                let r = radius
                    .map(pickup::clamp_pickup_radius)
                    .unwrap_or_else(|| rt.config.behavior.clamped_pickup_radius());
                rt.set_mode(BotMode::Pickup { radius: r });
                r
            };
            reply(
                bot,
                in_chat,
                &format!("Collecting nearby drops within {r:.1} blocks."),
            );
        }
        BotCommand::Logs => {
            let path = state.0.lock().log_file_path.clone();
            match path {
                Some(p) => reply(bot, in_chat, &format!("Logs are being saved to: {p}")),
                None => reply(bot, in_chat, "File logging is disabled in config.toml."),
            }
        }
        BotCommand::Status => {
            let vitals = perception::vital_status(bot);
            let rt = state.0.lock();
            let queue_info = if rt.command_queue.is_empty() {
                String::new()
            } else {
                format!(", queued={}", rt.command_queue.len())
            };
            let status = match vitals {
                Some(v) => format!(
                    "mode={}, hp={:.1}, food={} (sat={:.1}), pos=({:.1},{:.1},{:.1}){queue_info}",
                    rt.active_status,
                    v.health,
                    v.food,
                    v.saturation,
                    v.position.x,
                    v.position.y,
                    v.position.z
                ),
                None => format!("mode={}{queue_info}", rt.active_status),
            };
            reply(bot, in_chat, &status);
        }
        BotCommand::Help { topic } => {
            for line in help_lines(topic.as_deref()) {
                reply(bot, in_chat, line);
            }
        }
    }
}

fn help_lines(topic: Option<&str>) -> Vec<&'static str> {
    match topic {
        Some("move" | "follow" | "goto") => vec![
            "Move commands: !follow [me|player], !come, !goto <x> <y> <z>, !home, !pause, !resume, !stay, !stop",
            "Examples: !follow me | !goto 10 64 -20 | !home | !pause | !resume | !stop",
        ],
        Some("mine") => vec![
            "Mine commands: !mine <block_name> [count], !mineat <x> <y> <z>",
            "Examples: !mine oak_log 12 | !mine iron_ore 5 | !mineat 10 64 -20",
        ],
        Some("build" | "place") => vec![
            "Build commands: !place <block> <x> <y> <z>, !build <pillar|wall|floor|shelter|file>",
            "Examples: !build wall cobblestone 5 3 | !build shelter oak_planks | !build file house.json",
        ],
        Some("work" | "queue" | "pickup") => vec![
            "Work jobs: !work woodcut [noreplant], !work quarry [r depth | x1 y1 z1 x2 y2 z2], !work farm, !work deposit, !work guard [r], !pickup [radius]",
            "Queue & stations: !queue <add <cmd>|list|clear|skip>, !setbed [x y z], !sleep, !autosleep <on|off>, !setsupply, !setdropoff, !restock, !deposit, !logs",
        ],
        Some("gear" | "equip" | "eat" | "inventory" | "inv") => vec![
            "Gear & survival: !equip, !eat, !inventory (!inv), !restock (pull missing gear/food from supply chest), !sleep, !status",
        ],
        Some("fight" | "combat" | "guard") => vec![
            "Combat commands: !fight on (auto self-defense), !fight off, !fight hunt (seek monsters), !guard [radius]",
        ],
        _ => vec![
            "What I can do (use !command or bare command from trusted players):",
            "[Move] !follow [me|name], !come, !goto <x> <y> <z>, !home, !pause, !resume, !stay, !stop",
            "[Mine/Build] !mine <block> [n], !mineat <x> <y> <z>, !place <block> <x> <y> <z>, !build <pillar|wall|floor|shelter|file>",
            "[Work/Queue] !work <woodcut|quarry|farm|deposit|guard>, !pickup [radius], !queue <add|list|clear|skip>, !setbed, !sleep, !setsupply, !setdropoff, !restock",
            "[Gear/Fight] !equip, !eat, !inventory, !fight <on|off|hunt>, !status, !logs | Tip: !help <move|mine|build|work|gear|fight>",
        ],
    }
}

fn anchor_pos_for_station(bot: &Client, sender: Option<&str>) -> Option<azalea::Vec3> {
    sender
        .and_then(|name| perception::find_player_by_name(bot, name).map(|(_, p)| p))
        .or_else(|| bot.position().ok())
}

fn resolve_nearby_chest(
    bot: &Client,
    sender: Option<&str>,
    explicit: Option<BlockPos>,
) -> Option<BlockPos> {
    if explicit.is_some() {
        return explicit;
    }
    let anchor = anchor_pos_for_station(bot, sender)?;
    let world = bot.world().ok()?;
    let chest_states = BlockStates::from(
        [BlockKind::Chest, BlockKind::TrappedChest, BlockKind::Barrel].as_slice(),
    );
    let found = world.read().find_block(anchor, &chest_states)?;
    (found.center().distance_to(anchor) <= 24.0).then_some(found)
}

fn resolve_nearby_bed(
    bot: &Client,
    sender: Option<&str>,
    explicit: Option<BlockPos>,
) -> Option<BlockPos> {
    if explicit.is_some() {
        return explicit;
    }
    let anchor = anchor_pos_for_station(bot, sender)?;
    let world = bot.world().ok()?;
    let bed_states = BlockStates::from(&*BEDS);
    let found = world.read().find_block(anchor, &bed_states)?;
    (found.center().distance_to(anchor) <= 24.0).then_some(found)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Condvar, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    };

    use tracing_subscriber::fmt::MakeWriter;

    use super::NonBlockingWriter;

    struct BlockingWriter {
        gate: Arc<(StdMutex<bool>, Condvar)>,
        out: Arc<StdMutex<Vec<u8>>>,
        started: Arc<AtomicBool>,
    }

    impl std::io::Write for BlockingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.started.store(true, Ordering::SeqCst);
            let (lock, cvar) = &*self.gate;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cvar.wait(open).unwrap();
            }
            self.out.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn non_blocking_writer_drops_instead_of_stalling_when_output_blocks() {
        let gate = Arc::new((StdMutex::new(false), Condvar::new()));
        let out = Arc::new(StdMutex::new(Vec::new()));
        let started = Arc::new(AtomicBool::new(false));
        let writer = NonBlockingWriter::spawn(
            BlockingWriter {
                gate: Arc::clone(&gate),
                out: Arc::clone(&out),
                started: Arc::clone(&started),
            },
            2,
        );

        // First write blocks inside the background thread once picked up.
        {
            let mut w = writer.make_writer();
            std::io::Write::write_all(&mut w, b"first\n").unwrap();
        }
        while !started.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }

        // Fill the bounded queue and overflow it; none of these calls may block.
        for i in 0..10 {
            let mut w = writer.make_writer();
            std::io::Write::write_all(&mut w, format!("msg-{i}\n").as_bytes()).unwrap();
        }

        // Unblock the writer and verify queued lines flush without panicking.
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        writer.tx.send(b"last\n".to_vec()).unwrap();
        drop(writer);

        // Wait briefly for the background thread to drain `last`.
        for _ in 0..100 {
            if out.lock().unwrap().ends_with(b"last\n") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let written = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        assert!(written.starts_with("first\n"));
        assert!(written.ends_with("last\n"));
    }
}
