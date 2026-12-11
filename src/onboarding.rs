//! First-run onboarding.
//!
//! The wizard is intentionally small: choose a provider, provide or import a
//! credential, discover models, pick a default, and save the result. Every step
//! is also available non-interactively through `miniagi setup --provider ...`.

use anyhow::{bail, Result};
use std::io::{self, Write};
use std::path::Path;

use crate::auth;
use crate::config::{ensure_home, Config};
use crate::models;
use crate::providers::{self, ProviderDef};
use crate::secrets::{self, Secrets};
use crate::ui::UI;
use crate::utils::{is_tty_stdin, is_tty_stdout};

pub struct SetupOptions {
    pub provider: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub no_sync: bool,
}

/// True when the agent has no usable provider and the user should be offered setup.
pub fn needs_setup(home: &Path, provider_override: Option<&str>) -> bool {
    if provider_override.is_some() {
        return false;
    }
    let mut config = Config::load(home);
    config.apply_env();
    if config.provider != "auto" {
        return false;
    }
    let secrets = Secrets::load(&home.join("SECRETS.md"));
    crate::llm::detect_provider(&secrets).is_err()
}

pub fn interactive(home: &Path, config: &mut Config, ui: &UI) -> Result<()> {
    if !is_tty_stdin() || !is_tty_stdout() {
        bail!(
            "no model provider is configured. Run `miniagi setup --provider <id> --api-key <key>` \
             or add credentials to {}",
            home.join("SECRETS.md").display()
        );
    }
    ensure_home(home, false)?;
    let secrets_path = home.join("SECRETS.md");

    println!();
    println!("{}", ui.bold("MiniAGI first-run setup"));
    println!(
        "{}",
        ui.dim("Choose a provider. Nothing is sent anywhere until you pick a model.")
    );
    println!();

    let list = providers::picker_list();
    for (index, def) in list.iter().enumerate() {
        let tag = if def.env_vars.is_empty() {
            "no key required".to_string()
        } else {
            def.env_label()
        };
        println!("  {:>2}. {:<30} {}", index + 1, def.label, ui.dim(&tag));
    }
    println!();

    let selection = prompt(ui, "Provider number or id [1]: ")?.unwrap_or_default();
    let def = if selection.is_empty() {
        list.first().copied()
    } else if let Ok(number) = selection.parse::<usize>() {
        list.get(number.saturating_sub(1)).copied()
    } else {
        providers::find(&selection)
    };
    let Some(def) = def else {
        bail!("unknown provider '{selection}'. Run `miniagi providers` to list ids.")
    };
    println!();
    println!("{} {}", ui.dim("provider:"), def.label);
    if !def.note.is_empty() {
        ui.info(def.note);
    }

    let mut credential = auth::resolve(def, &Secrets::load(&secrets_path));
    if credential.is_none() {
        credential = auth::import(def);
    }
    if let Some(existing) = &credential {
        ui.info(&format!("found {}", existing.describe()));
        if !confirm(ui, "Use this credential? [Y/n]: ")? {
            credential = None;
        }
    }

    if def.needs_key() && credential.is_none() {
        if let Some(hint) = auth::import_hint(def) {
            ui.info(hint);
        }
        let env_key = key_env(def);
        let value = read_secret(
            ui,
            &format!("Paste {} ({}), blank to skip: ", def.auth.label(), env_key),
        )?;
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            secrets::upsert_file(&secrets_path, env_key, value.trim())?;
            credential = Some(auth::Credential::new(
                value.trim().to_string(),
                format!("env:{env_key}"),
                def.auth == providers::AuthKind::OAuth,
            ));
            ui.success(&format!("saved {env_key} to {}", secrets_path.display()));
        }
    }

    if def.needs_key() && credential.is_none() {
        ui.warn("no credential provided; setup will use the static model list");
    }

    let mut base_url = base_from_env(def);
    if def.id == "custom" || def.base_url.is_empty() {
        let current = base_url.clone().unwrap_or_else(|| def.base_url.to_string());
        let label = if current.is_empty() {
            "Base URL (OpenAI-compatible, e.g. http://localhost:8000/v1): "
        } else {
            "Base URL"
        };
        let answer = prompt(ui, &format!("{label} [{current}]: "))?;
        if let Some(answer) = answer.filter(|value| !value.trim().is_empty()) {
            base_url = Some(answer.trim().to_string());
        }
    }

    let secrets_now = Secrets::load(&secrets_path);
    let timeout = config.http_timeout.max(5);
    let models = {
        ui.info("syncing models…");
        match models::sync(home, def, &secrets_now, base_url.as_deref(), timeout) {
            Ok(models) => models,
            Err(error) => {
                ui.warn(&format!("model sync failed: {error}"));
                models::fallback(def)
            }
        }
    };
    if !models.is_empty() {
        ui.success(&models::describe_sync(def, &models));
    }

    let model = choose_model(ui, def, &models)?;
    let Some(model) = model else {
        ui.warn("no model selected; run `miniagi setup` again when ready");
        config.provider = def.id.to_string();
        config.save(home)?;
        return Ok(());
    };

    config.provider = def.id.to_string();
    config.model = Some(model.clone());
    if let Some(base_url) = base_url.filter(|value| !value.is_empty()) {
        config.base_url = Some(base_url);
    }
    config.save(home)?;

    println!();
    ui.success(&format!("configured {} · {}", def.label, model));
    ui.info(&format!("config: {}", home.join("config.json").display()));
    ui.info("run `miniagi doctor` to verify, then `miniagi` to chat");
    Ok(())
}

/// Scriptable setup used by `miniagi setup --provider ...`.
pub fn scripted(home: &Path, config: &mut Config, options: &SetupOptions, ui: &UI) -> Result<()> {
    ensure_home(home, false)?;
    let secrets_path = home.join("SECRETS.md");
    let def = match &options.provider {
        Some(name) => providers::find(name).ok_or_else(|| {
            anyhow::anyhow!("unknown provider '{name}'. Run `miniagi providers` to list ids.")
        })?,
        None => providers::detect_with_secrets(&Secrets::load(&secrets_path)).ok_or_else(|| {
            anyhow::anyhow!("no provider specified and no configured credential was detected")
        })?,
    };

    if let Some(key) = options
        .api_key
        .as_deref()
        .filter(|key| !key.trim().is_empty())
    {
        let env_key = key_env(def);
        secrets::upsert_file(&secrets_path, env_key, key.trim())?;
        ui.success(&format!("saved {env_key}"));
    }

    let base_url = options
        .base_url
        .clone()
        .or_else(|| base_from_env(def))
        .filter(|value| !value.is_empty())
        .or_else(|| {
            if def.base_url.is_empty() {
                None
            } else {
                Some(def.base_url.to_string())
            }
        });
    if def.base_url.is_empty() && base_url.is_none() && def.id != "bedrock" {
        bail!(
            "provider '{}' needs a base URL. Pass --base-url or set {}",
            def.id,
            if def.base_url_env.is_empty() {
                "a base URL environment variable"
            } else {
                def.base_url_env[0]
            }
        );
    }

    let secrets_now = Secrets::load(&secrets_path);
    if def.needs_key() && auth::resolve(def, &secrets_now).is_none() {
        bail!(
            "provider '{}' needs a credential. Pass --api-key or set {}",
            def.id,
            def.env_label()
        );
    }

    let models = if options.no_sync {
        models::fallback(def)
    } else {
        models::sync(
            home,
            def,
            &secrets_now,
            base_url.as_deref(),
            config.http_timeout.max(5),
        )?
    };
    let model = options
        .model
        .clone()
        .or_else(|| models::preferred(&models, def))
        .ok_or_else(|| anyhow::anyhow!("no model available for provider '{}'", def.id))?;

    config.provider = def.id.to_string();
    config.model = Some(model.clone());
    if let Some(base_url) = base_url.filter(|value| !value.is_empty()) {
        config.base_url = Some(base_url);
    }
    config.save(home)?;

    ui.success(&format!("configured {} · {}", def.label, model));
    if !models.is_empty() {
        ui.info(&models::describe_sync(def, &models));
    }
    Ok(())
}

fn key_env(def: &ProviderDef) -> &'static str {
    def.env_vars.first().copied().unwrap_or("MINIAGI_API_KEY")
}

fn base_from_env(def: &ProviderDef) -> Option<String> {
    def.base_url_env.iter().find_map(|name| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    })
}

fn choose_model(ui: &UI, def: &ProviderDef, models: &[String]) -> Result<Option<String>> {
    if models.is_empty() {
        let answer = prompt(ui, "Model name (blank to skip): ")?;
        return Ok(answer.filter(|value| !value.trim().is_empty()));
    }
    println!();
    let shown = models.len().min(30);
    for (index, model) in models.iter().take(shown).enumerate() {
        println!("  {:>2}. {}", index + 1, model);
    }
    if models.len() > shown {
        ui.info(&format!("… {} more", models.len() - shown));
    }
    let preferred = models::preferred(models, def).unwrap_or_else(|| models[0].clone());
    let default_index = models
        .iter()
        .position(|model| model == &preferred)
        .map(|index| index + 1)
        .unwrap_or(1);
    let answer = prompt(
        ui,
        &format!("Default model number or name [{default_index}]: "),
    )?
    .unwrap_or_default();
    if answer.trim().is_empty() {
        return Ok(Some(preferred));
    }
    if let Ok(number) = answer.trim().parse::<usize>() {
        if let Some(model) = models.get(number.saturating_sub(1)) {
            return Ok(Some(model.clone()));
        }
    }
    Ok(Some(answer.trim().to_string()))
}

fn prompt(ui: &UI, text: &str) -> Result<Option<String>> {
    ui.prompt(text);
    let mut line = String::new();
    if io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim().to_string()))
}

fn confirm(ui: &UI, text: &str) -> Result<bool> {
    let answer = prompt(ui, text)?.unwrap_or_default();
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "" | "y" | "yes"
    ))
}

fn read_secret(ui: &UI, text: &str) -> Result<Option<String>> {
    let hide = is_tty_stdin();
    if hide {
        let _ = std::process::Command::new("stty").arg("-echo").status();
    }
    ui.prompt(text);
    let _ = io::stdout().flush();
    let mut line = String::new();
    let read = io::stdin().read_line(&mut line);
    if hide {
        let _ = std::process::Command::new("stty").arg("echo").status();
        println!();
    }
    if read.unwrap_or(0) == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim().to_string()))
}

/// Convenience for `miniagi init`: create the home then offer setup.
pub fn after_init(home: &Path, ui: &UI) -> Result<()> {
    if !needs_setup(home, None) {
        return Ok(());
    }
    let mut config = Config::load(home);
    interactive(home, &mut config, ui)
}
