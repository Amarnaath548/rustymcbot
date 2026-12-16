use std::path::{Component, PathBuf};

use azalea::{
    BlockPos,
    core::identifier::Identifier,
    registry::builtin::BlockKind,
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
pub enum BotCommand {
    Follow { target: Option<String> },
    Come,
    Stay,
    Stop,
    Mine { block: BlockKind, count: Option<usize> },
    MineAt { pos: BlockPos },
    Build(BuildSpec),
    Work(WorkSpec),
    Equip,
    Eat,
    Fight(FightSetting),
    SetHome,
    SetBed { pos: Option<BlockPos> },
    Sleep,
    AutoSleep { enabled: bool },
    SetSupply { pos: Option<BlockPos> },
    SetDropoff { pos: Option<BlockPos> },
    Restock,
    Deposit,
    Logs,
    Status,
    Help { topic: Option<String> },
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
                .map(|s| s.parse::<i32>().map_err(|_| format!("Invalid height '{s}'")))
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
                .map(|s| s.parse::<i32>().map_err(|_| format!("Invalid height '{s}'")))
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
                    .map(|s| s.parse::<i32>().map_err(|_| format!("Invalid radius '{s}'")))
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
        assert!(matches!(parse_command("!guard nan", "!", true), Some(Err(_))));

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
}
