# mc26_bot

An autonomous Minecraft Java Edition **26.3** bot written in Rust using [Azalea](https://github.com/azalea-rs/azalea).

It can follow players, pathfind, mine resources (with tool-tier awareness), build structures, run automated woodcut/quarry/farm/deposit/guard jobs, auto-equip armor/weapons/tools/shields, eat food when low, sleep in a designated bed, restock from a supply chest, and deposit task items into a drop-off chest.

## Requirements

- **Rust `nightly` toolchain** (configured via [rust-toolchain.toml](rust-toolchain.toml) with `rustfmt` and `clippy` components; CI is pinned to `nightly-2026-12-15`)
- **Windows GNU target (`x86_64-pc-windows-gnu`)**: MinGW-w64 (`gcc.exe` and `dlltool.exe`, e.g. WinLibs UCRT at `C:\mingw64\bin`) on your `PATH`
- **Minecraft Java Edition 26.3** server or Open-to-LAN world

## Quick Start

1. **First run:** just start the bot. If `config.toml` is missing it asks a few questions (server, bot name, login mode, who may command it, prefix) and writes the file for you. To set things up by hand instead, copy [config.example.toml](config.example.toml) to `config.toml` (`config.toml` is gitignored so your server address and runtime-saved stations stay local) and configure it:
   ```toml
   [connection]
   server = "127.0.0.1:25565"
   bot_username = "RustHelper"
   auth_mode = "offline" # or "microsoft"
   microsoft_email = ""
   auto_reconnect = true
   reconnect_delay_secs = 10

   [owners]
   trusted = ["Player"] # your Minecraft username (case-insensitive)
   command_prefix = "!"
   ```
   *(See [Safety notes](#safety-notes) before using `offline` auth.)*
2. Ensure `C:\mingw64\bin` (or your MinGW-w64 `bin` folder) is in `PATH`:
   ```powershell
   $env:PATH = "C:\mingw64\bin;$env:PATH"
   ```
3. Build and run:
   ```powershell
   cargo run
   ```
4. Run unit tests:
   ```powershell
   cargo test
   ```

## Commands

In-game chat commands from trusted players require the configured prefix (default `!`, e.g. `!mine oak_log 8`) so normal chat is ignored; bare commands remain available in the terminal console (e.g. `mine oak_log 8`). Completed mining, building, work, and deposit jobs report a chat summary (blocks mined/placed/failed and items deposited) and automatically advance to the next queued command when finished.

### Movement & Task Control
| Command | Description |
| :--- | :--- |
| `!follow [me \| player]` | Follow you or a specific player (`!follow me` follows the sender) |
| `!come` | Walk to your current position |
| `!goto <x> <y> <z>` | Navigate to exact block coordinates (validated within world bounds) |
| `!home` | Navigate back to the configured drop-off / home chest |
| `!pause` | Pause the active task without losing progress |
| `!resume` | Resume a paused task |
| `!stay` | Stop the current task/pathfinding and stay put |
| `!stop` | Stop the current task/pathfinding (auto-deposits task items if a drop-off chest is configured) |

### Mining & Building
| Command | Description |
| :--- | :--- |
| `!mine <block> [count]` | Find and mine blocks of the given type (`oak_log`, `stone`, `iron_ore`, etc.) |
| `!mineat <x> <y> <z>` | Mine the block at exact coordinates |
| `!place <block> <x> <y> <z>` | Place a block at exact coordinates |
| `!build pillar <block> [height]` | Build a vertical pillar |
| `!build wall <block> [width] [height]` | Build a wall |
| `!build floor <block> [width] [depth]` | Build a floor |
| `!build shelter [block]` | Build a simple shelter (defaults to cobblestone) |
| `!build file <name.json>` | Build from a JSON blueprint inside `blueprints/` (max 4,096 blocks), e.g. `[{"x":0,"y":0,"z":0,"block":"oak_planks"}]` |

### Work Jobs & Queue
| Command | Description |
| :--- | :--- |
| `!work woodcut [noreplant]` | Harvest nearby trees (replants saplings by default) |
| `!work quarry [radius depth \| x1 y1 z1 x2 y2 z2]` | Dig out a quarry box (capped at 50,000 blocks) |
| `!work farm` | Harvest mature crops and replant seeds |
| `!work deposit` / `!deposit` | Store non-gear/collected items in the drop-off chest |
| `!work guard [radius]` / `!guard [radius]` | Patrol and attack nearby hostiles within radius (clamped to `1..=64`) |
| `!pickup [radius]` | Collect nearby dropped items within radius (defaults to `behavior.pickup_radius` `8.0`, clamped `1..=24`) |
| `!queue add <command...>` | Add a command to the FIFO job queue (max 16 entries; nested `!queue` rejected; leading `!` optional on subcommand) |
| `!queue list` | List queued commands |
| `!queue clear` | Clear all queued commands |
| `!queue skip` | Cancel the current job and immediately run the next queued command |

### Stations (Bed, Supply & Drop-off Chests)
| Command | Description |
| :--- | :--- |
| `!setbed [x y z]` | Designate a bed (searches within 24 blocks if omitted) and save to `config.toml` |
| `!sleep` | Walk to the designated bed and sleep |
| `!autosleep <on \| off>` | Toggle automatic sleeping at night / during thunderstorms |
| `!setsupply [x y z]` | Designate a supply chest (`!restock` / `auto_restock`) |
| `!setdropoff [x y z]` / `!sethome` | Designate a drop-off chest (`!deposit` / `auto_dropoff` / `!home`) |
| `!restock` | Pull needed weapons, tools, shield, or food from the supply chest |

### Gear, Combat, Status & Logs
| Command | Description |
| :--- | :--- |
| `!equip` | Equip best armor, shield, weapon, and hotbar tools |
| `!eat` | Eat food from inventory |
| `!inventory` / `!inv` | Print a compact summary of inventory stacks and empty main slots (split across messages if needed) |
| `!fight on \| off \| hunt` | Toggle self-defense or actively hunt nearby hostiles |
| `!status` | Report mode, health, hunger, and coordinates |
| `!logs` / `!savelog` | Print the active session log file path (saved under `logs/`) |
| `!help [topic]` | List commands (`!help <move\|mine\|build\|work\|gear\|fight>`) |

## Project Structure

- [src/main.rs](src/main.rs) — Azalea client setup, logging, chat/console command dispatch, and MC 26.3 mining-progress plugin fix
- [src/config.rs](src/config.rs) — TOML configuration (`connection`, `owners`, `behavior`, `stations`, `logging`)
- [src/state.rs](src/state.rs) — Shared runtime state and task cancellation generation
- [src/commands.rs](src/commands.rs) — Chat and console command parser
- [src/movement.rs](src/movement.rs) — Pathfinder wrappers and follow controller
- [src/perception.rs](src/perception.rs) — Player/hostile detection, targeting scores, and vital stats
- [src/equipment.rs](src/equipment.rs) — Armor/weapon/tool scoring, tag-based tier checks, vanilla mining speed, eating, restock/deposit
- [src/combat.rs](src/combat.rs) — Cooldown-aware melee combat, creeper kiting, and self-defense/hunt loops
- [src/mining.rs](src/mining.rs) — Safe pathing, tool selection, block breaking, and cancellation/timeout handling
- [src/building.rs](src/building.rs) — Structure generation and bottom-up block placement
- [src/work.rs](src/work.rs) — Brain loop, auto-sleep, woodcut/quarry/farm/deposit jobs

## Safety notes

- **`offline` auth mode trusts usernames only**: When `auth_mode = "offline"` is set in `config.toml`, player identity is not cryptographically verified and `[owners].trusted` is matched by username only (case-insensitively). On a public or untrusted server, anyone could join under a trusted username and control the bot.
- **Use `offline` mode only in trusted environments**: Only run `offline` mode on `localhost`, a private trusted LAN, or behind a whitelist / authentication proxy. For public or untrusted servers, use `auth_mode = "microsoft"`.

## Troubleshooting

- **Why did the bot stop?** The log in `logs/` records the reason: a `Disconnected:` line for server kicks, `PANIC in thread ...` (with location and backtrace) for crashes, and `Ctrl+C received; shutting down.` when you stop it yourself.
- **Bot vanished while the window was open?** On Windows, clicking inside the console used to pause the program (Quick Edit mode), so the server timed the bot out. The bot now turns Quick Edit off at startup.
