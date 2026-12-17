//! First-run interactive setup: asks a few questions in the terminal and builds a `BotConfig`.
//!
//! Runs only when `config.toml` is missing and stdin is a terminal, so it adds no
//! dependencies and no cost once the config exists.

use std::io::{self, BufRead, Write};

use eyre::bail;

use crate::config::{AuthMode, BotConfig, ConnectionConfig, OwnersConfig};

/// Splits a comma/space separated list of names, dropping blanks and case-insensitive duplicates.
pub fn parse_trusted_list(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !out.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            out.push(name.to_owned());
        }
    }
    out
}

pub fn validate_username(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let valid_len = (3..=16).contains(&name.len());
    if !valid_len || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("Minecraft names are 3-16 letters, digits or underscores.".to_owned());
    }
    Ok(name.to_owned())
}

pub fn validate_server(raw: &str) -> Result<String, String> {
    let addr = raw.trim();
    if addr.is_empty() || addr.chars().any(char::is_whitespace) {
        return Err("Enter an address like 127.0.0.1:25565 (no spaces).".to_owned());
    }
    if let Some((host, port)) = addr.rsplit_once(':')
        && (host.is_empty() || !port.parse::<u16>().is_ok_and(|p| p != 0))
    {
        return Err("Port must be a number from 1 to 65535.".to_owned());
    }
    Ok(addr.to_owned())
}

fn validate_auth(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "offline" | "o" => Ok("offline".to_owned()),
        "microsoft" | "m" | "online" => Ok("microsoft".to_owned()),
        _ => Err("Type 'offline' or 'microsoft'.".to_owned()),
    }
}

fn validate_trusted(raw: &str) -> Result<String, String> {
    let names = parse_trusted_list(raw);
    if names.is_empty() {
        return Err("Enter at least one Minecraft name.".to_owned());
    }
    for name in &names {
        validate_username(name)?;
    }
    Ok(names.join(","))
}

fn validate_prefix(raw: &str) -> Result<String, String> {
    let prefix = raw.trim();
    if prefix.is_empty() || prefix.chars().count() > 3 || prefix.chars().any(char::is_whitespace) {
        return Err("Use 1-3 characters with no spaces, e.g. !".to_owned());
    }
    Ok(prefix.to_owned())
}

/// Asks one question. Empty input accepts `default`; invalid input re-asks.
/// If input ends (EOF) the default is used when valid, otherwise setup fails
/// instead of looping forever.
fn ask(
    reader: &mut impl BufRead,
    out: &mut impl Write,
    question: &str,
    default: Option<&str>,
    validate: impl Fn(&str) -> Result<String, String>,
) -> eyre::Result<String> {
    loop {
        match default {
            Some(d) => write!(out, "{question} [{d}]: ")?,
            None => write!(out, "{question}: ")?,
        }
        out.flush()?;

        let mut line = String::new();
        let bytes_read = reader.read_line(&mut line)?;
        let trimmed = line.trim();
        let candidate = if trimmed.is_empty() {
            default.unwrap_or("")
        } else {
            trimmed
        };

        match validate(candidate) {
            Ok(value) => return Ok(value),
            Err(msg) => {
                writeln!(out, "  {msg}")?;
                if bytes_read == 0 {
                    bail!("Input closed before setup finished.");
                }
            }
        }
    }
}

pub fn run_setup(reader: &mut impl BufRead, out: &mut impl Write) -> eyre::Result<BotConfig> {
    writeln!(
        out,
        "First-time setup. Press Enter to accept the value in [brackets].\n"
    )?;

    let server = ask(
        reader,
        out,
        "Server address (for Open-to-LAN, use the port shown in chat)",
        Some("127.0.0.1:25565"),
        validate_server,
    )?;
    let bot_username = ask(
        reader,
        out,
        "Bot's Minecraft name",
        Some("RustHelper"),
        validate_username,
    )?;
    let auth = ask(
        reader,
        out,
        "Login mode: offline (local/LAN) or microsoft",
        Some("offline"),
        validate_auth,
    )?;
    let trusted = ask(
        reader,
        out,
        "Your Minecraft name(s) allowed to command the bot (comma separated)",
        None,
        validate_trusted,
    )?;
    let prefix = ask(
        reader,
        out,
        "Chat command prefix",
        Some("!"),
        validate_prefix,
    )?;

    let auth_mode = if auth == "microsoft" {
        AuthMode::Microsoft
    } else {
        AuthMode::Offline
    };
    if auth_mode == AuthMode::Offline {
        writeln!(
            out,
            "\nNote: on an offline-mode server anyone can join under a trusted name, \
             so only use offline mode on worlds you control."
        )?;
    }

    let defaults = BotConfig::default();
    Ok(BotConfig {
        connection: ConnectionConfig {
            server,
            bot_username,
            auth_mode,
            ..defaults.connection
        },
        owners: OwnersConfig {
            trusted: parse_trusted_list(&trusted),
            command_prefix: prefix,
        },
        ..defaults
    })
}

pub fn run_interactive() -> eyre::Result<BotConfig> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut out = io::stdout();
    run_setup(&mut reader, &mut out)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn run(input: &str) -> eyre::Result<BotConfig> {
        let mut out = Vec::new();
        run_setup(&mut Cursor::new(input.to_owned()), &mut out)
    }

    #[test]
    fn trusted_list_splits_and_dedupes() {
        assert_eq!(
            parse_trusted_list("Alice, bob  ALICE,,Carol"),
            vec!["Alice", "bob", "Carol"]
        );
        assert!(parse_trusted_list(" , ").is_empty());
    }

    #[test]
    fn validators_reject_bad_input() {
        assert!(validate_username("ab").is_err());
        assert!(validate_username("has space").is_err());
        assert!(validate_username(&"x".repeat(17)).is_err());
        assert_eq!(validate_username(" Steve_1 ").as_deref(), Ok("Steve_1"));

        assert!(validate_server("").is_err());
        assert!(validate_server("my server").is_err());
        assert!(validate_server("host:0").is_err());
        assert!(validate_server("host:99999").is_err());
        assert!(validate_server(":25565").is_err());
        assert_eq!(validate_server("localhost").as_deref(), Ok("localhost"));
        assert_eq!(
            validate_server("127.0.0.1:55652").as_deref(),
            Ok("127.0.0.1:55652")
        );

        assert!(validate_prefix("").is_err());
        assert!(validate_prefix("!! !").is_err());
        assert!(validate_prefix("abcd").is_err());
        assert!(validate_auth("nope").is_err());
        assert!(validate_trusted("ok_name, x").is_err());
    }

    #[test]
    fn setup_uses_answers_and_defaults() {
        let cfg = run("play.example.com:25565\n\n\nAlice, bob\n\n").unwrap();
        assert_eq!(cfg.connection.server, "play.example.com:25565");
        assert_eq!(cfg.connection.bot_username, "RustHelper");
        assert_eq!(cfg.connection.auth_mode, AuthMode::Offline);
        assert_eq!(cfg.owners.trusted, vec!["Alice", "bob"]);
        assert_eq!(cfg.owners.command_prefix, "!");
        // Untouched sections keep their defaults.
        assert_eq!(
            cfg.connection.reconnect_delay_secs,
            ConnectionConfig::default().reconnect_delay_secs
        );
    }

    #[test]
    fn setup_reasks_after_invalid_answer() {
        let cfg = run("bad server\n127.0.0.1:1234\nBot_One\nmicrosoft\nSteve\n?\n").unwrap();
        assert_eq!(cfg.connection.server, "127.0.0.1:1234");
        assert_eq!(cfg.connection.bot_username, "Bot_One");
        assert_eq!(cfg.connection.auth_mode, AuthMode::Microsoft);
        assert_eq!(cfg.owners.command_prefix, "?");
    }

    #[test]
    fn setup_fails_on_closed_input_without_trusted_name() {
        assert!(run("").is_err());
    }
}
