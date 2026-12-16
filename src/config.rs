use std::path::Path;

use azalea::BlockPos;
use eyre::WrapErr;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BotConfig {
    pub connection: ConnectionConfig,
    pub owners: OwnersConfig,
    pub behavior: BehaviorConfig,
    #[serde(default)]
    pub stations: StationsConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ConnectionConfig {
    pub server: String,
    pub bot_username: String,
    pub auth_mode: AuthMode,
    pub microsoft_email: String,
    pub auto_reconnect: bool,
    pub reconnect_delay_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    Offline,
    Microsoft,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct OwnersConfig {
    pub trusted: Vec<String>,
    pub command_prefix: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct BehaviorConfig {
    pub follow_start_distance: f64,
    pub follow_stop_distance: f64,
    pub self_defense: bool,
    pub auto_equip: bool,
    pub aggro_range: f64,
    pub guard_radius: f64,
    pub creeper_kite_distance: f64,
    pub eat_health_threshold: f32,
    pub eat_hunger_threshold: u32,
    pub attack_cooldown_threshold: f32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct StationsConfig {
    pub bed: Option<[i32; 3]>,
    pub supply_chest: Option<[i32; 3]>,
    pub dropoff_chest: Option<[i32; 3]>,
    pub auto_sleep: bool,
    pub auto_restock: bool,
    pub auto_dropoff: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct LoggingConfig {
    pub enabled: bool,
    pub dir: String,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            server: "127.0.0.1:25565".to_owned(),
            bot_username: "RustHelper".to_owned(),
            auth_mode: AuthMode::Offline,
            microsoft_email: String::new(),
            auto_reconnect: true,
            reconnect_delay_secs: 10,
        }
    }
}

impl Default for OwnersConfig {
    fn default() -> Self {
        Self {
            trusted: vec!["Player".to_owned()],
            command_prefix: "!".to_owned(),
        }
    }
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            follow_start_distance: 4.5,
            follow_stop_distance: 2.5,
            self_defense: true,
            auto_equip: true,
            aggro_range: 8.0,
            guard_radius: 14.0,
            creeper_kite_distance: 4.5,
            eat_health_threshold: 14.0,
            eat_hunger_threshold: 14,
            attack_cooldown_threshold: 0.95,
        }
    }
}

impl Default for StationsConfig {
    fn default() -> Self {
        Self {
            bed: None,
            supply_chest: None,
            dropoff_chest: None,
            auto_sleep: true,
            auto_restock: true,
            auto_dropoff: true,
        }
    }
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: "logs".to_owned(),
        }
    }
}

impl Default for BotConfig {
    fn default() -> Self {
        Self {
            connection: ConnectionConfig::default(),
            owners: OwnersConfig::default(),
            behavior: BehaviorConfig::default(),
            stations: StationsConfig::default(),
            logging: LoggingConfig::default(),
        }
    }
}

impl StationsConfig {
    pub fn bed_pos(&self) -> Option<BlockPos> {
        self.bed.map(|[x, y, z]| BlockPos::new(x, y, z))
    }

    pub fn supply_pos(&self) -> Option<BlockPos> {
        self.supply_chest.map(|[x, y, z]| BlockPos::new(x, y, z))
    }

    pub fn dropoff_pos(&self) -> Option<BlockPos> {
        self.dropoff_chest.map(|[x, y, z]| BlockPos::new(x, y, z))
    }
}

impl BotConfig {
    pub fn load_or_default(path: &Path) -> eyre::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .wrap_err_with(|| format!("Failed to read {}", path.display()))?;
        let cfg: Self = toml::from_str(&raw)
            .wrap_err_with(|| format!("Failed to parse {}", path.display()))?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> eyre::Result<()> {
        let serialized = toml::to_string_pretty(self)
            .wrap_err("Failed to serialize BotConfig to TOML")?;
        // Write to a temp file then rename so a crash can't leave a truncated config.
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, serialized)
            .wrap_err_with(|| format!("Failed to write {}", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .wrap_err_with(|| format!("Failed to replace {}", path.display()))?;
        Ok(())
    }

    pub fn is_trusted_owner(&self, username: &str) -> bool {
        self.owners
            .trusted
            .iter()
            .any(|u| u.eq_ignore_ascii_case(username))
    }
}
