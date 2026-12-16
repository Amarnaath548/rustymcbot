# mc26_bot

An autonomous Minecraft Java Edition **26.3** bot written in Rust using [Azalea](https://github.com/azalea-rs/azalea).

It can follow players, pathfind, mine resources (with tool-tier awareness), build structures, run automated woodcut/quarry/farm/deposit/guard jobs, auto-equip armor/weapons/tools/shields, eat food when low, sleep in a designated bed, restock from a supply chest, and deposit task items into a drop-off chest.

## Requirements

- **Rust `nightly` toolchain** (configured via [rust-toolchain.toml](rust-toolchain.toml))
- **Windows GNU target (`x86_64-pc-windows-gnu`)**: MinGW-w64 (`gcc.exe` and `dlltool.exe`, e.g. WinLibs UCRT at `C:\mingw64\bin`) on your `PATH`
- **Minecraft Java Edition 26.3** server or Open-to-LAN world

## Quick Start

1. Configure [config.toml](config.toml):
   ```toml
   [connection]
   server = "127.0.0.1:55652"
   bot_username = "RustHelper"
   auth_mode = "offline" # or "microsoft"
   microsoft_email = ""

   [owners]
   trusted = ["king"] # your Minecraft username (case-insensitive)
   command_prefix = "!"
   ```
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

Trusted players can send commands in in-game chat (prefixed with `!`, e.g. `!mine oak_log 8`) or type bare commands in the terminal console (e.g. `mine oak_log 8`).

### Movement
| Command | Description |
| :--- | :--- |
| `!follow [me \| player]` | Follow you or a specific player (`!follow me` follows the sender) |
| `!come` | Walk to your current position |
| `!stay` / `!stop` | Cancel the current task/pathfinding (auto-deposits if a drop-off chest is configured) |

### Mining & Building
| Command | Description |
| :--- | :--- |
| `!mine <block> [count]` | Find and mine blocks of the given type (`oak_log`, `stone`, `iron_ore`, etc.) |
| `!mineat <x> <y> <z>` | Mine the block at exact coordinates |
| `!place <block> <x> <y> <z>` | Place a block at exact coordinates |
| `!build pillar <block> [height]` | Build a vertical pillar |
| `!build wall <block> [width] [height]` | Build a wall |
| `!build floor <block> [width] [depth]` | Build a floor |
| `!build shelter [block]` | Build a simple shelter (defaults to oak planks/cobblestone) |
| `!build file <path.json>` | Build from a JSON blueprint `[{ "x": 0, "y": 0, "z": 0, "block": "oak_planks" }, ...]` |

### Work Jobs
| Command | Description |
| :--- | :--- |
| `!work woodcut [noreplant]` | Harvest nearby trees (replants saplings by default) |
| `!work quarry [radius depth \| x1 y1 z1 x2 y2 z2]` | Dig out a quarry box |
| `!work farm` | Harvest mature crops and replant seeds |
| `!work deposit` / `!deposit` | Store non-gear/collected items in the drop-off chest |
| `!work guard [radius]` / `!guard [radius]` | Patrol and attack nearby hostiles within radius |

### Stations (Bed, Supply & Drop-off Chests)
| Command | Description |
| :--- | :--- |
| `!setbed [x y z]` | Designate a bed (searches within 24 blocks if omitted) and save to `config.toml` |
| `!sleep` | Walk to the designated bed and sleep |
| `!autosleep <on \| off>` | Toggle automatic sleeping at night / during thunderstorms |
| `!setsupply [x y z]` | Designate a supply chest (`!restock` / `auto_restock`) |
| `!setdropoff [x y z]` / `!sethome` | Designate a drop-off chest (`!deposit` / `auto_dropoff`) |
| `!restock` | Pull needed weapons, tools, shield, or food from the supply chest |

### Gear, Combat, Status & Logs
| Command | Description |
| :--- | :--- |
| `!equip` | Equip best armor, shield, weapon, and hotbar tools |
| `!eat` | Eat food from inventory |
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
