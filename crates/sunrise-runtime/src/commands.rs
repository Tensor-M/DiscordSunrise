use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::sync::Arc;
use sunrise_abi::{
    CommandDef, CommandInvocation, CommandOptionType, CommandResult, Snowflake,
};

use crate::error::RuntimeError;

pub type CommandHandler =
    Arc<dyn Fn(&CommandInvocation) -> Result<CommandResult, RuntimeError> + Send + Sync>;

struct RegisteredCommand {
    def: CommandDef,
    handler: CommandHandler,
}

#[derive(Default)]
pub struct CommandRegistry {
    commands: RwLock<BTreeMap<String, RegisteredCommand>>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self {
            commands: RwLock::new(BTreeMap::new()),
        }
    }

    pub fn register(
        &self,
        def: CommandDef,
        handler: CommandHandler,
    ) -> Result<(), RuntimeError> {
        let name = def.name.trim().trim_start_matches('/').to_ascii_lowercase();
        if name.is_empty() || name.contains(' ') {
            return Err(RuntimeError::Command(format!(
                "invalid command name '{}'",
                def.name
            )));
        }
        let mut normalized = def;
        normalized.name = name.clone();
        self.commands.write().insert(
            name,
            RegisteredCommand {
                def: normalized,
                handler,
            },
        );
        Ok(())
    }

    pub fn unregister_plugin(&self, plugin_id: &str) {
        self.commands
            .write()
            .retain(|_, entry| entry.def.plugin_id != plugin_id);
    }

    pub fn list(&self) -> Vec<CommandDef> {
        self.commands
            .read()
            .values()
            .map(|entry| entry.def.clone())
            .collect()
    }

    pub fn suggest(&self, input: &str) -> Vec<CommandDef> {
        let trimmed = input.trim();
        let needle = trimmed
            .strip_prefix('/')
            .unwrap_or(trimmed)
            .to_ascii_lowercase();
        self.commands
            .read()
            .values()
            .filter(|entry| entry.def.name.starts_with(&needle))
            .map(|entry| entry.def.clone())
            .collect()
    }

    pub fn is_slash_command(input: &str) -> bool {
        let trimmed = input.trim_start();
        let Some(rest) = trimmed.strip_prefix('/') else {
            return false;
        };
        rest.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    }

    /// The command that `input` would run.
    pub fn find(&self, input: &str) -> Option<CommandDef> {
        if !Self::is_slash_command(input) {
            return None;
        }
        let (name, _) = tokenize_slash_command(input)?;
        self.commands.read().get(&name).map(|entry| entry.def.clone())
    }

    pub fn parse_and_dispatch(
        &self,
        input: &str,
        channel_id: Option<Snowflake>,
        guild_id: Option<Snowflake>,
    ) -> Result<Option<CommandResult>, RuntimeError> {
        if !Self::is_slash_command(input) {
            return Ok(None);
        }
        let Some((name, tokens)) = tokenize_slash_command(input) else {
            return Ok(None);
        };
        let (def, handler) = {
            let map = self.commands.read();
            let Some(entry) = map.get(&name) else {
                return Ok(None);
            };
            (entry.def.clone(), entry.handler.clone())
        };
        let args = parse_command_args(&def, &tokens)?;
        let invocation = CommandInvocation {
            command_name: def.name,
            channel_id,
            guild_id,
            args_json: serde_json::to_string(&args)?,
        };
        let result = handler(&invocation)?;
        Ok(Some(result))
    }
}

pub fn tokenize_slash_command(input: &str) -> Option<(String, Vec<String>)> {
    let trimmed = input.trim();
    let rest = trimmed.strip_prefix('/')?;
    if rest.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quotes {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch.is_whitespace() && !in_quotes {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    if parts.is_empty() {
        return None;
    }
    let cmd = parts.remove(0).to_ascii_lowercase();
    if !cmd
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some((cmd, parts))
}

fn parse_command_args(
    def: &CommandDef,
    tokens: &[String],
) -> Result<serde_json::Map<String, serde_json::Value>, RuntimeError> {
    let mut args = serde_json::Map::new();
    let mut positional_idx = 0usize;
    let mut leftover_positional = Vec::new();

    for token in tokens {
        if let Some((key, value)) = token.split_once(':') {
            let key_lower = key.to_ascii_lowercase();
            if let Some(opt) = def
                .options
                .iter()
                .find(|o| o.name.eq_ignore_ascii_case(&key_lower))
            {
                let parsed = parse_option_value(&opt.name, opt.option_type, value)?;
                args.insert(opt.name.clone(), parsed);
                continue;
            }
        }
        leftover_positional.push(token.as_str());
    }

    for value in leftover_positional {
        while positional_idx < def.options.len()
            && args.contains_key(&def.options[positional_idx].name)
        {
            positional_idx += 1;
        }
        if let Some(opt) = def.options.get(positional_idx) {
            let parsed = parse_option_value(&opt.name, opt.option_type, value)?;
            args.insert(opt.name.clone(), parsed);
            positional_idx += 1;
        } else if let Some(last_opt) = def.options.last() {
            if last_opt.option_type == CommandOptionType::String {
                let existing = args
                    .get(&last_opt.name)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let combined = if existing.is_empty() {
                    value.to_owned()
                } else {
                    format!("{existing} {value}")
                };
                args.insert(last_opt.name.clone(), serde_json::Value::String(combined));
            }
        }
    }

    for opt in &def.options {
        if opt.required && !args.contains_key(&opt.name) {
            return Err(RuntimeError::Command(format!(
                "command '/{}' missing required option '{}'",
                def.name, opt.name
            )));
        }
    }
    Ok(args)
}

fn parse_option_value(
    name: &str,
    option_type: CommandOptionType,
    raw: &str,
) -> Result<serde_json::Value, RuntimeError> {
    match option_type {
        CommandOptionType::String => Ok(serde_json::Value::String(raw.to_owned())),
        CommandOptionType::Integer => raw
            .parse::<i64>()
            .map(|n| serde_json::Value::Number(n.into()))
            .map_err(|_| RuntimeError::Command(format!("option '{name}' expects integer: '{raw}'"))),
        CommandOptionType::Number => {
            let num: f64 = raw
                .parse()
                .map_err(|_| RuntimeError::Command(format!("option '{name}' expects number: '{raw}'")))?;
            serde_json::Number::from_f64(num)
                .map(serde_json::Value::Number)
                .ok_or_else(|| RuntimeError::Command(format!("option '{name}' number must be finite")))
        }
        CommandOptionType::Boolean => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(serde_json::Value::Bool(true)),
            "false" | "0" | "no" | "off" => Ok(serde_json::Value::Bool(false)),
            _ => Err(RuntimeError::Command(format!(
                "option '{name}' expects boolean: '{raw}'"
            ))),
        },
        CommandOptionType::User => {
            let stripped = raw
                .trim_start_matches("<@!")
                .trim_start_matches("<@")
                .trim_end_matches('>');
            stripped
                .parse::<u64>()
                .map(|_| serde_json::Value::String(stripped.to_owned()))
                .map_err(|_| RuntimeError::Command(format!("option '{name}' expects user id: '{raw}'")))
        }
        CommandOptionType::Channel => {
            let stripped = raw.trim_start_matches("<#").trim_end_matches('>');
            stripped
                .parse::<u64>()
                .map(|_| serde_json::Value::String(stripped.to_owned()))
                .map_err(|_| RuntimeError::Command(format!("option '{name}' expects channel id: '{raw}'")))
        }
        CommandOptionType::Role => {
            let stripped = raw.trim_start_matches("<@&").trim_end_matches('>');
            stripped
                .parse::<u64>()
                .map(|_| serde_json::Value::String(stripped.to_owned()))
                .map_err(|_| RuntimeError::Command(format!("option '{name}' expects role id: '{raw}'")))
        }
    }
}
