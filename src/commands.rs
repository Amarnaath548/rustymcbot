use std::{
    collections::HashMap,
    path::{Component, PathBuf},
};

use azalea::{
    BlockPos,
    core::identifier::Identifier,
    registry::{
        builtin::{BlockKind, ItemKind},
        item::ItemStack,
    },
};

#[derive(Debug, Clone, PartialEq)]
pub enum BuildSpec {
    Single {
        pos: BlockPos,
        block: BlockKind,
    },
    Pillar {
        block: BlockKind,
        height: i32,
    },
    Wall {
        block: BlockKind,
        width: i32,
        height: i32,
    },
    Floor {
        block: BlockKind,
        width: i32,
        depth: i32,
    },
    Shelter {
        block: BlockKind,
    },
    BlueprintFile {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum WorkSpec {
    Woodcut { replant: bool },
    QuarryRadius { radius: i32, depth: i32 },
    QuarryBox { min: BlockPos, max: BlockPos },
    Farm,
    Deposit,
    Guard { radius: Option<f64> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FightSetting {
    On,
    Off,
    Hunt,
}

#[derive(Debug, Clone, PartialEq)]
pub enum QueueAction {
    Add(Box<BotCommand>),
    List,
    Clear,
    Skip,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BotCommand {
    Follow {
        target: Option<String>,
    },
    Come,
    Stay,
    Stop,
    Goto {
        pos: BlockPos,
    },
    Home,
    Pause,
    Resume,
    Mine {
        block: BlockKind,
        count: Option<usize>,
    },
    MineAt {
        pos: BlockPos,
    },
    Build(BuildSpec),
    Work(WorkSpec),
    Equip,
    Eat,
    Fight(FightSetting),
    SetHome,
    SetBed {
        pos: Option<BlockPos>,
    },
    Sleep,
    AutoSleep {
        enabled: bool,
    },
    SetSupply {
        pos: Option<BlockPos>,
    },
    SetDropoff {
        pos: Option<BlockPos>,
    },
    Restock,
    Deposit,
    Queue(QueueAction),
    Inventory,
    Pickup {
        radius: Option<f64>,
    },
    Logs,
    Status,
    Help {
        topic: Option<String>,
    },
}

impl BotCommand {
    /// Commands that keep running until stopped; anything queued behind them waits.
    pub fn never_finishes(&self) -> bool {
        matches!(
            self,
            BotCommand::Follow { .. }
                | BotCommand::Fight(FightSetting::Hunt)
                | BotCommand::Work(WorkSpec::Guard { .. })
        )
    }

    pub fn summary(&self) -> String {
        match self {
            BotCommand::Follow { target: Some(t) } => format!("follow {t}"),
            BotCommand::Follow { target: None } => "follow me".to_owned(),
            BotCommand::Come => "come".to_owned(),
            BotCommand::Stay => "stay".to_owned(),
            BotCommand::Stop => "stop".to_owned(),
            BotCommand::Goto { pos } => format!("goto {} {} {}", pos.x, pos.y, pos.z),
            BotCommand::Home => "home".to_owned(),
            BotCommand::Pause => "pause".to_owned(),
            BotCommand::Resume => "resume".to_owned(),
            BotCommand::Mine {
                block,
                count: Some(c),
            } => format!("mine {block:?} {c}"),
            BotCommand::Mine { block, count: None } => format!("mine {block:?}"),
            BotCommand::MineAt { pos } => format!("mineat {} {} {}", pos.x, pos.y, pos.z),
            BotCommand::Build(spec) => format!("build {spec:?}"),
            BotCommand::Work(spec) => format!("work {spec:?}"),
            BotCommand::Equip => "equip".to_owned(),
            BotCommand::Eat => "eat".to_owned(),
            BotCommand::Fight(s) => format!("fight {s:?}"),
            BotCommand::SetHome => "sethome".to_owned(),
            BotCommand::SetBed { pos } => format!("setbed {pos:?}"),
            BotCommand::Sleep => "sleep".to_owned(),
            BotCommand::AutoSleep { enabled } => format!("autosleep {enabled}"),
            BotCommand::SetSupply { pos } => format!("setsupply {pos:?}"),
            BotCommand::SetDropoff { pos } => format!("setdropoff {pos:?}"),
            BotCommand::Restock => "restock".to_owned(),
            BotCommand::Deposit => "deposit".to_owned(),
            BotCommand::Queue(act) => format!("queue {act:?}"),
            BotCommand::Inventory => "inventory".to_owned(),
            BotCommand::Pickup { radius: Some(r) } => format!("pickup {r:.1}"),
            BotCommand::Pickup { radius: None } => "pickup".to_owned(),
            BotCommand::Logs => "logs".to_owned(),
            BotCommand::Status => "status".to_owned(),
            BotCommand::Help { topic } => format!("help {topic:?}"),
        }
    }
}

pub fn parse_block_kind(name: &str) -> Result<BlockKind, String> {
    let trimmed = name.trim().to_ascii_lowercase();
    let normalized = if trimmed.contains(':') {
        trimmed
    } else {
        format!("minecraft:{trimmed}")
    };
    let ident: Identifier = normalized
        .parse()
        .map_err(|_| format!("Invalid block identifier '{name}'"))?;
    BlockKind::try_from(ident).map_err(|_| format!("Unknown Minecraft 26.3 block '{name}'"))
}

pub fn parse_command(
    raw: &str,
    prefix: &str,
    require_prefix: bool,
) -> Option<Result<BotCommand, String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let body = if let Some(rest) = trimmed.strip_prefix(prefix) {
        rest.trim()
    } else if require_prefix {
        return None;
    } else {
        trimmed
    };

    if body.is_empty() {
        return None;
    }

    let parts: Vec<&str> = body.split_whitespace().collect();
    let cmd = parts[0].to_ascii_lowercase();
    let args = &parts[1..];

    Some(match cmd.as_str() {
        "follow" => {
            let target = args
                .first()
                .map(|s| (*s).to_owned())
                .filter(|s| !s.eq_ignore_ascii_case("me"));
            Ok(BotCommand::Follow { target })
        }
        "come" => Ok(BotCommand::Come),
        "stay" => Ok(BotCommand::Stay),
        "stop" => Ok(BotCommand::Stop),
        "goto" => parse_goto(args),
        "home" => Ok(BotCommand::Home),
        "pause" => Ok(BotCommand::Pause),
        "resume" => Ok(BotCommand::Resume),
        "equip" => Ok(BotCommand::Equip),
        "eat" => Ok(BotCommand::Eat),
        "sethome" => Ok(BotCommand::SetHome),
        "setbed" => parse_optional_pos(args, "setbed").map(|pos| BotCommand::SetBed { pos }),
        "sleep" => Ok(BotCommand::Sleep),
        "autosleep" => parse_autosleep(args),
        "setsupply" => {
            parse_optional_pos(args, "setsupply").map(|pos| BotCommand::SetSupply { pos })
        }
        "setdropoff" => {
            parse_optional_pos(args, "setdropoff").map(|pos| BotCommand::SetDropoff { pos })
        }
        "restock" => Ok(BotCommand::Restock),
        "deposit" => Ok(BotCommand::Deposit),
        "queue" => parse_queue(args, prefix),
        "inventory" | "inv" => Ok(BotCommand::Inventory),
        "pickup" => parse_pickup(args),
        "logs" | "savelog" => Ok(BotCommand::Logs),
        "status" => Ok(BotCommand::Status),
        "help" | "commands" | "?" => Ok(BotCommand::Help {
            topic: args.first().map(|s| s.to_ascii_lowercase()),
        }),
        "mine" => parse_mine(args),
        "mineat" => parse_mine_at(args),
        "place" => parse_place(args),
        "build" => parse_build(args),
        "work" => parse_work(args),
        "fight" => parse_fight(args),
        "guard" => parse_guard(args),
        _ => Err(format!("Unknown command '{cmd}'. Try {prefix}help")),
    })
}

const MAX_QUARRY_VOLUME: i64 = 50_000;

fn parse_i32(arg: Option<&&str>, label: &str) -> Result<i32, String> {
    let s = arg.ok_or_else(|| format!("Missing {label}"))?;
    s.parse::<i32>()
        .map_err(|_| format!("Invalid integer for {label}: '{s}'"))
}

fn parse_mine(args: &[&str]) -> Result<BotCommand, String> {
    let block_str = args
        .first()
        .ok_or_else(|| "Usage: mine <block_name> [count]".to_owned())?;
    let block = parse_block_kind(block_str)?;
    let count = if let Some(c) = args.get(1) {
        let parsed = c
            .parse::<usize>()
            .map_err(|_| format!("Invalid count '{c}'"))?;
        if parsed == 0 {
            return Err("Count must be >= 1".to_owned());
        }
        Some(parsed)
    } else {
        None
    };
    Ok(BotCommand::Mine { block, count })
}

fn parse_mine_at(args: &[&str]) -> Result<BotCommand, String> {
    if args.len() < 3 {
        return Err("Usage: mineat <x> <y> <z>".to_owned());
    }
    let x = parse_i32(args.first(), "x")?;
    let y = parse_i32(args.get(1), "y")?;
    let z = parse_i32(args.get(2), "z")?;
    Ok(BotCommand::MineAt {
        pos: BlockPos::new(x, y, z),
    })
}

fn parse_place(args: &[&str]) -> Result<BotCommand, String> {
    if args.len() < 4 {
        return Err("Usage: place <block_name> <x> <y> <z>".to_owned());
    }
    let block = parse_block_kind(args[0])?;
    let x = parse_i32(args.get(1), "x")?;
    let y = parse_i32(args.get(2), "y")?;
    let z = parse_i32(args.get(3), "z")?;
    Ok(BotCommand::Build(BuildSpec::Single {
        pos: BlockPos::new(x, y, z),
        block,
    }))
}

fn parse_build(args: &[&str]) -> Result<BotCommand, String> {
    let kind = args
        .first()
        .ok_or_else(|| "Usage: build <pillar|wall|floor|shelter|file> ...".to_owned())?
        .to_ascii_lowercase();

    match kind.as_str() {
        "pillar" => {
            let block = parse_block_kind(
                args.get(1)
                    .ok_or_else(|| "Usage: build pillar <block> [height]".to_owned())?,
            )?;
            let height = args
                .get(2)
                .map(|s| {
                    s.parse::<i32>()
                        .map_err(|_| format!("Invalid height '{s}'"))
                })
                .transpose()?
                .unwrap_or(4)
                .clamp(1, 64);
            Ok(BotCommand::Build(BuildSpec::Pillar { block, height }))
        }
        "wall" => {
            let block = parse_block_kind(
                args.get(1)
                    .ok_or_else(|| "Usage: build wall <block> [width] [height]".to_owned())?,
            )?;
            let width = args
                .get(2)
                .map(|s| s.parse::<i32>().map_err(|_| format!("Invalid width '{s}'")))
                .transpose()?
                .unwrap_or(5)
                .clamp(1, 32);
            let height = args
                .get(3)
                .map(|s| {
                    s.parse::<i32>()
                        .map_err(|_| format!("Invalid height '{s}'"))
                })
                .transpose()?
                .unwrap_or(3)
                .clamp(1, 16);
            Ok(BotCommand::Build(BuildSpec::Wall {
                block,
                width,
                height,
            }))
        }
        "floor" => {
            let block = parse_block_kind(
                args.get(1)
                    .ok_or_else(|| "Usage: build floor <block> [width] [depth]".to_owned())?,
            )?;
            let width = args
                .get(2)
                .map(|s| s.parse::<i32>().map_err(|_| format!("Invalid width '{s}'")))
                .transpose()?
                .unwrap_or(5)
                .clamp(1, 32);
            let depth = args
                .get(3)
                .map(|s| s.parse::<i32>().map_err(|_| format!("Invalid depth '{s}'")))
                .transpose()?
                .unwrap_or(5)
                .clamp(1, 32);
            Ok(BotCommand::Build(BuildSpec::Floor {
                block,
                width,
                depth,
            }))
        }
        "shelter" => {
            let block = args
                .get(1)
                .map(|s| parse_block_kind(s))
                .transpose()?
                .unwrap_or(BlockKind::Cobblestone);
            Ok(BotCommand::Build(BuildSpec::Shelter { block }))
        }
        "file" => {
            let path = args
                .get(1)
                .ok_or_else(|| "Usage: build file <blueprint.json>".to_owned())?;
            // Blueprints must stay inside ./blueprints/.
            let p = PathBuf::from(path);
            if p.components().next().is_none()
                || p.components().any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err(
                    "Blueprint must be a plain file name inside the blueprints/ folder".to_owned(),
                );
            }
            Ok(BotCommand::Build(BuildSpec::BlueprintFile {
                path: PathBuf::from("blueprints").join(p),
            }))
        }
        _ => Err(format!(
            "Unknown build preset '{kind}'. Expected pillar, wall, floor, shelter, or file"
        )),
    }
}

fn parse_work(args: &[&str]) -> Result<BotCommand, String> {
    let job = args
        .first()
        .ok_or_else(|| "Usage: work <woodcut|quarry|farm|deposit|guard>".to_owned())?
        .to_ascii_lowercase();

    match job.as_str() {
        "woodcut" | "chop" => {
            let replant = args.get(1).is_none_or(|s| *s != "noreplant");
            Ok(BotCommand::Work(WorkSpec::Woodcut { replant }))
        }
        "farm" => Ok(BotCommand::Work(WorkSpec::Farm)),
        "deposit" => Ok(BotCommand::Work(WorkSpec::Deposit)),
        "guard" => parse_guard(&args[1..]),
        "quarry" => {
            if args.len() >= 7 {
                let x1 = parse_i32(args.get(1), "x1")?;
                let y1 = parse_i32(args.get(2), "y1")?;
                let z1 = parse_i32(args.get(3), "z1")?;
                let x2 = parse_i32(args.get(4), "x2")?;
                let y2 = parse_i32(args.get(5), "y2")?;
                let z2 = parse_i32(args.get(6), "z2")?;
                let span = |a: i32, b: i32| (i64::from(a) - i64::from(b)).abs() + 1;
                let volume = span(x1, x2) * span(y1, y2) * span(z1, z2);
                if volume > MAX_QUARRY_VOLUME {
                    return Err(format!(
                        "Quarry box too large ({volume} blocks, max {MAX_QUARRY_VOLUME})"
                    ));
                }
                let min = BlockPos::new(x1.min(x2), y1.min(y2), z1.min(z2));
                let max = BlockPos::new(x1.max(x2), y1.max(y2), z1.max(z2));
                Ok(BotCommand::Work(WorkSpec::QuarryBox { min, max }))
            } else {
                let radius = args
                    .get(1)
                    .map(|s| {
                        s.parse::<i32>()
                            .map_err(|_| format!("Invalid radius '{s}'"))
                    })
                    .transpose()?
                    .unwrap_or(2)
                    .clamp(1, 16);
                let depth = args
                    .get(2)
                    .map(|s| s.parse::<i32>().map_err(|_| format!("Invalid depth '{s}'")))
                    .transpose()?
                    .unwrap_or(3)
                    .clamp(1, 32);
                Ok(BotCommand::Work(WorkSpec::QuarryRadius { radius, depth }))
            }
        }
        _ => Err(format!(
            "Unknown work job '{job}'. Expected woodcut, quarry, farm, deposit, or guard"
        )),
    }
}

fn parse_fight(args: &[&str]) -> Result<BotCommand, String> {
    let setting = args
        .first()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "hunt".to_owned());
    match setting.as_str() {
        "on" | "auto" => Ok(BotCommand::Fight(FightSetting::On)),
        "off" => Ok(BotCommand::Fight(FightSetting::Off)),
        "hunt" => Ok(BotCommand::Fight(FightSetting::Hunt)),
        _ => Err("Usage: fight <on|off|hunt>".to_owned()),
    }
}

fn parse_guard(args: &[&str]) -> Result<BotCommand, String> {
    let radius = args
        .first()
        .map(|s| {
            s.parse::<f64>()
                .ok()
                .filter(|r| r.is_finite())
                .map(|r| r.clamp(1.0, 64.0))
                .ok_or_else(|| format!("Invalid radius '{s}'"))
        })
        .transpose()?;
    Ok(BotCommand::Work(WorkSpec::Guard { radius }))
}

fn parse_pickup(args: &[&str]) -> Result<BotCommand, String> {
    if args.len() > 1 {
        return Err("Usage: pickup [radius]".to_owned());
    }
    let radius = args
        .first()
        .map(|s| {
            s.parse::<f64>()
                .ok()
                .filter(|r| r.is_finite())
                .map(|r| {
                    r.clamp(
                        crate::config::PICKUP_RADIUS_MIN,
                        crate::config::PICKUP_RADIUS_MAX,
                    )
                })
                .ok_or_else(|| format!("Invalid radius '{s}'"))
        })
        .transpose()?;
    Ok(BotCommand::Pickup { radius })
}

fn parse_optional_pos(args: &[&str], cmd_name: &str) -> Result<Option<BlockPos>, String> {
    if args.is_empty() {
        return Ok(None);
    }
    if args.len() < 3 {
        return Err(format!("Usage: {cmd_name} [x y z]"));
    }
    let x = parse_i32(args.first(), "x")?;
    let y = parse_i32(args.get(1), "y")?;
    let z = parse_i32(args.get(2), "z")?;
    Ok(Some(BlockPos::new(x, y, z)))
}

fn parse_autosleep(args: &[&str]) -> Result<BotCommand, String> {
    match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("on" | "true" | "enable") => Ok(BotCommand::AutoSleep { enabled: true }),
        Some("off" | "false" | "disable") => Ok(BotCommand::AutoSleep { enabled: false }),
        _ => Err("Usage: autosleep <on|off>".to_owned()),
    }
}

const MAX_GOTO_XZ: i32 = 30_000_000;
const MIN_GOTO_Y: i32 = -2048;
const MAX_GOTO_Y: i32 = 2048;

fn parse_goto(args: &[&str]) -> Result<BotCommand, String> {
    if args.len() != 3 {
        return Err("Usage: goto <x> <y> <z>".to_owned());
    }
    let x = parse_i32(args.first(), "x")?;
    let y = parse_i32(args.get(1), "y")?;
    let z = parse_i32(args.get(2), "z")?;
    if !(-MAX_GOTO_XZ..=MAX_GOTO_XZ).contains(&x)
        || !(MIN_GOTO_Y..=MAX_GOTO_Y).contains(&y)
        || !(-MAX_GOTO_XZ..=MAX_GOTO_XZ).contains(&z)
    {
        return Err(format!(
            "Coordinates out of range (x/z within ±{MAX_GOTO_XZ}, y within {MIN_GOTO_Y}..={MAX_GOTO_Y})"
        ));
    }
    Ok(BotCommand::Goto {
        pos: BlockPos::new(x, y, z),
    })
}

fn parse_queue(args: &[&str], prefix: &str) -> Result<BotCommand, String> {
    let sub = args
        .first()
        .ok_or_else(|| "Usage: queue <add <command...>|list|clear|skip>".to_owned())?
        .to_ascii_lowercase();
    match sub.as_str() {
        "add" => {
            if args.len() < 2 {
                return Err("Usage: queue add <command...>".to_owned());
            }
            let raw_sub = args[1..].join(" ");
            let Some(parsed) = parse_command(&raw_sub, prefix, false) else {
                return Err("Usage: queue add <command...>".to_owned());
            };
            let cmd = parsed?;
            if matches!(cmd, BotCommand::Queue(_)) {
                return Err("Nested !queue commands are not allowed inside !queue add.".to_owned());
            }
            Ok(BotCommand::Queue(QueueAction::Add(Box::new(cmd))))
        }
        "list" => Ok(BotCommand::Queue(QueueAction::List)),
        "clear" => Ok(BotCommand::Queue(QueueAction::Clear)),
        "skip" => Ok(BotCommand::Queue(QueueAction::Skip)),
        _ => Err(format!(
            "Unknown queue action '{sub}'. Usage: queue <add <command...>|list|clear|skip>"
        )),
    }
}

fn item_short_name(kind: ItemKind) -> String {
    let ident: Identifier = kind.into();
    ident.path().to_owned()
}

/// Formats a compact summary of inventory stacks and empty slot count,
/// split across multiple chat chunks up to `max_len` characters without cutting entries in half.
pub fn format_inventory_chunks(
    slots: &[ItemStack],
    empty_slots: usize,
    max_len: usize,
) -> Vec<String> {
    let mut totals: HashMap<ItemKind, usize> = HashMap::new();
    for stack in slots {
        if stack.is_present() {
            let cnt = stack.count().max(0) as usize;
            if cnt > 0 {
                *totals.entry(stack.kind()).or_insert(0) += cnt;
            }
        }
    }

    if totals.is_empty() {
        return vec![format!("Inventory empty ({empty_slots} empty slots).")];
    }

    let mut items: Vec<(String, usize)> = totals
        .into_iter()
        .map(|(kind, count)| (item_short_name(kind), count))
        .collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let entries: Vec<String> = items
        .into_iter()
        .map(|(name, count)| format!("{name} x{count}"))
        .collect();

    let first_prefix = format!("Inv ({empty_slots} empty): ");
    let cont_prefix = "Inv (cont): ";
    let mut chunks = Vec::new();
    let mut current = String::new();

    for entry in entries {
        if current.is_empty() {
            let prefix = if chunks.is_empty() {
                first_prefix.as_str()
            } else {
                cont_prefix
            };
            if prefix.len() + entry.len() <= max_len {
                current.push_str(prefix);
            }
            current.push_str(&entry);
        } else if current.len() + 2 + entry.len() <= max_len {
            current.push_str(", ");
            current.push_str(&entry);
        } else {
            chunks.push(current.clone());
            current.clear();
            if cont_prefix.len() + entry.len() <= max_len {
                current.push_str(cont_prefix);
            }
            current.push_str(&entry);
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefixed_and_unprefixed_commands() {
        assert_eq!(parse_command("hello", "!", true), None);
        assert_eq!(
            parse_command("!follow Steve", "!", true),
            Some(Ok(BotCommand::Follow {
                target: Some("Steve".to_owned())
            }))
        );
        assert_eq!(
            parse_command("!follow me", "!", true),
            Some(Ok(BotCommand::Follow { target: None }))
        );
        assert_eq!(
            parse_command("follow me", "!", false),
            Some(Ok(BotCommand::Follow { target: None }))
        );
        assert_eq!(
            parse_command("equip", "!", false),
            Some(Ok(BotCommand::Equip))
        );
    }

    #[test]
    fn parses_mine_and_build_commands() {
        assert_eq!(
            parse_command("!mine oak_log 12", "!", true),
            Some(Ok(BotCommand::Mine {
                block: BlockKind::OakLog,
                count: Some(12),
            }))
        );
        assert_eq!(
            parse_command("!build wall cobblestone 6 4", "!", true),
            Some(Ok(BotCommand::Build(BuildSpec::Wall {
                block: BlockKind::Cobblestone,
                width: 6,
                height: 4,
            })))
        );
    }

    #[test]
    fn parses_work_and_fight_commands() {
        assert_eq!(
            parse_command("!work quarry 1 60 2 4 64 5", "!", true),
            Some(Ok(BotCommand::Work(WorkSpec::QuarryBox {
                min: BlockPos::new(1, 60, 2),
                max: BlockPos::new(4, 64, 5),
            })))
        );
        assert_eq!(
            parse_command("!fight hunt", "!", true),
            Some(Ok(BotCommand::Fight(FightSetting::Hunt)))
        );
        assert_eq!(
            parse_command("!help", "!", true),
            Some(Ok(BotCommand::Help { topic: None }))
        );
        assert_eq!(
            parse_command("help build", "!", false),
            Some(Ok(BotCommand::Help {
                topic: Some("build".to_owned())
            }))
        );
        assert_eq!(
            parse_command("!setbed 10 64 -5", "!", true),
            Some(Ok(BotCommand::SetBed {
                pos: Some(BlockPos::new(10, 64, -5))
            }))
        );
        assert_eq!(
            parse_command("!setsupply", "!", true),
            Some(Ok(BotCommand::SetSupply { pos: None }))
        );
        assert_eq!(
            parse_command("!setdropoff", "!", true),
            Some(Ok(BotCommand::SetDropoff { pos: None }))
        );
        assert_eq!(
            parse_command("!autosleep off", "!", true),
            Some(Ok(BotCommand::AutoSleep { enabled: false }))
        );
        assert_eq!(
            parse_command("!savelog", "!", true),
            Some(Ok(BotCommand::Logs))
        );
    }

    #[test]
    fn rejects_unsafe_or_oversized_arguments() {
        // Chat commands need the prefix when one is configured.
        assert_eq!(parse_command("stop that creeper", "!", true), None);

        // Guard radius is clamped; non-finite values are rejected.
        assert_eq!(
            parse_command("!guard 500", "!", true),
            Some(Ok(BotCommand::Work(WorkSpec::Guard { radius: Some(64.0) })))
        );
        assert!(matches!(
            parse_command("!guard nan", "!", true),
            Some(Err(_))
        ));

        // Quarry boxes are capped.
        assert!(matches!(
            parse_command("!work quarry 0 0 0 1000 1000 1000", "!", true),
            Some(Err(_))
        ));

        // Blueprints are confined to ./blueprints/.
        assert!(matches!(
            parse_command("!build file ../secret.json", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!build file /etc/passwd", "!", true),
            Some(Err(_))
        ));
        assert_eq!(
            parse_command("!build file house.json", "!", true),
            Some(Ok(BotCommand::Build(BuildSpec::BlueprintFile {
                path: PathBuf::from("blueprints").join("house.json"),
            })))
        );
    }

    #[test]
    fn parses_navigation_pause_inventory_and_queue_commands() {
        assert_eq!(
            parse_command("!goto 10 64 -20", "!", true),
            Some(Ok(BotCommand::Goto {
                pos: BlockPos::new(10, 64, -20),
            }))
        );
        assert!(matches!(
            parse_command("!goto 10.5 64 -20", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!goto 30000001 64 0", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!goto 0 5000 0", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!goto 10 64", "!", true),
            Some(Err(_))
        ));

        assert_eq!(
            parse_command("!home", "!", true),
            Some(Ok(BotCommand::Home))
        );
        assert_eq!(
            parse_command("!pause", "!", true),
            Some(Ok(BotCommand::Pause))
        );
        assert_eq!(
            parse_command("!resume", "!", true),
            Some(Ok(BotCommand::Resume))
        );
        assert_eq!(
            parse_command("!inventory", "!", true),
            Some(Ok(BotCommand::Inventory))
        );
        assert_eq!(
            parse_command("!inv", "!", true),
            Some(Ok(BotCommand::Inventory))
        );

        // Queue add supports both bare and prefixed subcommands.
        assert_eq!(
            parse_command("!queue add mine oak_log 8", "!", true),
            Some(Ok(BotCommand::Queue(QueueAction::Add(Box::new(
                BotCommand::Mine {
                    block: BlockKind::OakLog,
                    count: Some(8),
                }
            )))))
        );
        assert_eq!(
            parse_command("!queue add !goto 1 64 2", "!", true),
            Some(Ok(BotCommand::Queue(QueueAction::Add(Box::new(
                BotCommand::Goto {
                    pos: BlockPos::new(1, 64, 2),
                }
            )))))
        );
        assert_eq!(
            parse_command("!queue list", "!", true),
            Some(Ok(BotCommand::Queue(QueueAction::List)))
        );
        assert_eq!(
            parse_command("!queue clear", "!", true),
            Some(Ok(BotCommand::Queue(QueueAction::Clear)))
        );
        assert_eq!(
            parse_command("!queue skip", "!", true),
            Some(Ok(BotCommand::Queue(QueueAction::Skip)))
        );

        // Nested !queue is rejected.
        assert!(matches!(
            parse_command("!queue add queue list", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!queue add !queue skip", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!queue add", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!queue add !", "!", true),
            Some(Err(_))
        ));
    }

    #[test]
    fn formats_inventory_chunks_without_splitting_entries() {
        let empty = format_inventory_chunks(&[const { ItemStack::Empty }; 3], 3, 200);
        assert_eq!(empty, vec!["Inventory empty (3 empty slots)."]);

        // Aggregates identical item kinds and sorts descending by count.
        let small = format_inventory_chunks(
            &[
                ItemStack::new(ItemKind::Cobblestone, 32),
                ItemStack::new(ItemKind::OakLog, 16),
                ItemStack::new(ItemKind::Cobblestone, 64),
                ItemStack::Empty,
            ],
            1,
            200,
        );
        assert_eq!(small, vec!["Inv (1 empty): cobblestone x96, oak_log x16"]);

        // Long inventory splits cleanly across <= 200 char messages without cutting entries.
        let many = vec![
            ItemStack::new(ItemKind::Cobblestone, 64),
            ItemStack::new(ItemKind::CobbledDeepslate, 64),
            ItemStack::new(ItemKind::OakLog, 64),
            ItemStack::new(ItemKind::SpruceLog, 64),
            ItemStack::new(ItemKind::BirchLog, 64),
            ItemStack::new(ItemKind::IronIngot, 32),
            ItemStack::new(ItemKind::GoldIngot, 16),
            ItemStack::new(ItemKind::Diamond, 8),
            ItemStack::new(ItemKind::Coal, 48),
            ItemStack::new(ItemKind::CookedBeef, 24),
            ItemStack::new(ItemKind::Torch, 64),
            ItemStack::new(ItemKind::IronPickaxe, 1),
            ItemStack::new(ItemKind::IronAxe, 1),
            ItemStack::new(ItemKind::IronShovel, 1),
            ItemStack::new(ItemKind::WheatSeeds, 30),
        ];
        let chunks = format_inventory_chunks(&many, 21, 200);
        assert!(chunks.len() >= 2, "expected multi-chunk split: {chunks:?}");
        for chunk in &chunks {
            assert!(
                chunk.len() <= 200,
                "chunk exceeded 200 chars ({}): {chunk}",
                chunk.len()
            );
            assert!(!chunk.ends_with(','));
            assert!(!chunk.ends_with(", "));
        }
        let joined = chunks.join(" ");
        assert!(joined.contains("cobblestone x64"));
        assert!(joined.contains("cobbled_deepslate x64"));
        assert!(joined.contains("wheat_seeds x30"));
        assert!(joined.contains("iron_pickaxe x1"));
    }

    #[test]
    fn parses_pickup_command_and_validates_radius() {
        assert_eq!(
            parse_command("!pickup", "!", true),
            Some(Ok(BotCommand::Pickup { radius: None }))
        );
        assert_eq!(
            parse_command("!pickup 12.5", "!", true),
            Some(Ok(BotCommand::Pickup { radius: Some(12.5) }))
        );
        assert_eq!(
            parse_command("!pickup 0.2", "!", true),
            Some(Ok(BotCommand::Pickup { radius: Some(1.0) }))
        );
        assert_eq!(
            parse_command("!pickup 99", "!", true),
            Some(Ok(BotCommand::Pickup { radius: Some(24.0) }))
        );
        assert!(matches!(
            parse_command("!pickup nan", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!pickup inf", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!pickup abc", "!", true),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_command("!pickup 8 extra", "!", true),
            Some(Err(_))
        ));
    }
}
