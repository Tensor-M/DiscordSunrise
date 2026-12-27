use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::sync::Arc;
use sunrise_abi::{
    CommandChoiceValue, CommandDef, CommandInvocation, CommandOption, CommandOptionType,
    CommandResult, HostBridge, Snowflake,
};

use crate::error::RuntimeError;

const MAX_CHOICES: usize = 25;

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
        for option in &mut normalized.options {
            check_choices(option)?;
        }
        let mut commands = self.commands.write();
        if let Some(existing) = commands.get(&name) {
            if existing.def.plugin_id != normalized.plugin_id {
                let owner = existing.def.plugin_id.clone();
                return Err(RuntimeError::CommandTaken { name, owner });
            }
        }
        commands.insert(
            name,
            RegisteredCommand {
                def: normalized,
                handler,
            },
        );
        Ok(())
    }

    pub fn register_on(
        &self,
        bridge: &dyn HostBridge,
        def: CommandDef,
        handler: CommandHandler,
    ) -> Result<(), RuntimeError> {
        match self.register(def.clone(), handler) {
            Err(err @ RuntimeError::CommandTaken { .. }) => {
                bridge.log_plugin(&def.plugin_id, "warn", &err.to_string());
                Ok(())
            }
            result => {
                result?;
                Ok(bridge.register_command(def)?)
            }
        }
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

    /// Whether `input` has everything that its command needs.
    pub fn is_complete(&self, input: &str) -> bool {
        self.find(input)
            .is_some_and(|def| parse_command_args(&def, options_text(input)).is_ok())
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
        let Some((name, _)) = tokenize_slash_command(input) else {
            return Ok(None);
        };
        let (def, handler) = {
            let map = self.commands.read();
            let Some(entry) = map.get(&name) else {
                return Ok(None);
            };
            (entry.def.clone(), entry.handler.clone())
        };
        let args = parse_command_args(&def, options_text(input))?;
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
    let mut parts = split_words(rest);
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

fn split_words(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in text.chars() {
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
    parts
}

fn options_text(input: &str) -> &str {
    let options = input.trim().split_once(char::is_whitespace);
    options.map_or("", |(_, options)| options)
}

fn check_choices(option: &mut CommandOption) -> Result<(), RuntimeError> {
    let wrong = |what: &str| RuntimeError::Command(format!("option '{}' {what}", option.name));
    if option.choices.len() > MAX_CHOICES {
        return Err(wrong("has more than 25 choices"));
    }
    for choice in &mut option.choices {
        choice.name = choice.name.split_whitespace().collect::<Vec<_>>().join(" ");
        let has_right_type = matches!(
            (option.option_type, &choice.value),
            (CommandOptionType::String, CommandChoiceValue::String(_))
                | (CommandOptionType::Integer, CommandChoiceValue::Integer(_))
                | (
                    CommandOptionType::Number,
                    CommandChoiceValue::Integer(_) | CommandChoiceValue::Number(_)
                )
        );
        if choice.name.is_empty() {
            return Err(wrong("has a choice without a name"));
        }
        if !has_right_type {
            return Err(wrong("has a choice with a value of another type"));
        }
    }
    Ok(())
}

fn find_choice<'a>(option: &'a CommandOption, raw: &str) -> Option<&'a CommandChoiceValue> {
    let ignoring_case = raw.to_lowercase();
    let choices = &option.choices;
    choices
        .iter()
        .find(|choice| choice.name == raw)
        .or_else(|| choices.iter().find(|choice| choice.name.to_lowercase() == ignoring_case))
        .or_else(|| choices.iter().find(|choice| choice_text(&choice.value) == raw))
        .map(|choice| &choice.value)
}

fn choice_text(value: &CommandChoiceValue) -> String {
    match value {
        CommandChoiceValue::Integer(value) => value.to_string(),
        CommandChoiceValue::Number(value) => value.to_string(),
        CommandChoiceValue::String(value) => value.clone(),
    }
}

/// How many words are the name of a choice.
fn choice_len(option: &CommandOption, words: &[String]) -> Option<usize> {
    if option.choices.is_empty() {
        return None;
    }
    (1..=words.len())
        .rev()
        .find(|&len| find_choice(option, &words[..len].join(" ")).is_some())
}

struct NamedOption<'a> {
    option: &'a CommandOption,
    start: usize,
    value_start: usize,
}

fn find_named_options<'a>(def: &'a CommandDef, text: &str) -> Vec<NamedOption<'a>> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let start = at;
        if let Some(option) = def.options.iter().find(|option| is_named(&text[at..], &option.name)) {
            at += option.name.len() + 1;
            found.push(NamedOption {
                option,
                start,
                value_start: at,
            });
        }
        at += quoted_len(&text[at..]).unwrap_or(0);
        at += text[at..].find(char::is_whitespace).unwrap_or(text.len() - at);
        at = text.len() - text[at..].trim_start().len();
    }
    found
}

fn is_named(text: &str, name: &str) -> bool {
    text.split_once(':')
        .is_some_and(|(before, _)| before.eq_ignore_ascii_case(name))
}

fn quoted_len(text: &str) -> Option<usize> {
    let quoted = text.strip_prefix('"')?;
    let mut escaped = false;
    let end = quoted.find(|ch| {
        let is_end = ch == '"' && !escaped;
        escaped = ch == '\\' && !escaped;
        is_end
    })?;
    Some(end + 2)
}

fn parse_command_args(
    def: &CommandDef,
    text: &str,
) -> Result<serde_json::Map<String, serde_json::Value>, RuntimeError> {
    let mut args = serde_json::Map::new();
    let mut positional_idx = 0usize;
    let named = find_named_options(def, text);
    let named_start = named.first().map_or(text.len(), |first| first.start);
    let mut leftover_positional = split_words(&text[..named_start]);

    for (idx, NamedOption { option, value_start, .. }) in named.iter().enumerate() {
        let end = named.get(idx + 1).map_or(text.len(), |next| next.start);
        let value = text[*value_start..end].trim();
        if value.is_empty() {
            continue;
        }
        let is_quoted = quoted_len(value) == Some(value.len());
        let mut words = split_words(value);
        let len = choice_len(option, &words);
        let value = match option.option_type {
            CommandOptionType::String if !is_quoted && len.is_none() => value.to_owned(),
            _ => {
                let rest = words.split_off(len.unwrap_or(1).min(words.len()));
                leftover_positional.extend(rest);
                words.join(" ")
            }
        };
        let parsed = parse_option_value(option, &value)?;
        args.insert(option.name.clone(), parsed);
    }

    let mut leftover = &leftover_positional[..];
    while let Some(value) = leftover.first() {
        while positional_idx < def.options.len()
            && args.contains_key(&def.options[positional_idx].name)
        {
            positional_idx += 1;
        }
        if let Some(opt) = def.options.get(positional_idx) {
            let len = choice_len(opt, leftover).unwrap_or(1);
            let parsed = parse_option_value(opt, &leftover[..len].join(" "))?;
            args.insert(opt.name.clone(), parsed);
            positional_idx += 1;
            leftover = &leftover[len..];
            continue;
        }
        leftover = &leftover[1..];
        if let Some(last_opt) = def.options.last() {
            if last_opt.option_type == CommandOptionType::String && last_opt.choices.is_empty() {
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
    option: &CommandOption,
    raw: &str,
) -> Result<serde_json::Value, RuntimeError> {
    let name = &option.name;
    if let Some(value) = find_choice(option, raw) {
        return Ok(serde_json::to_value(value)?);
    }
    if !option.choices.is_empty() {
        let names: Vec<_> = option.choices.iter().map(|choice| choice.name.as_str()).collect();
        return Err(RuntimeError::Command(format!(
            "option '{name}' expects one of {}: '{raw}'",
            names.join(", ")
        )));
    }
    match option.option_type {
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
