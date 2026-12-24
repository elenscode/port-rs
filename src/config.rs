use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    version: u32,
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub forwards: Vec<Forward>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forward {
    pub id: Uuid,
    pub name: String,
    pub context: String,
    pub namespace: String,
    pub kind: Kind,
    pub target: String,
    pub local_port: u16,
    pub remote_port: u16,
    #[serde(default = "default_max_retries")]
    pub max_retries: u8,
}

pub fn default_max_retries() -> u8 {
    3
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Service,
    Pod,
}

impl Kind {
    pub fn other(self) -> Self {
        match self {
            Self::Service => Self::Pod,
            Self::Pod => Self::Service,
        }
    }

    pub fn resource(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Pod => "pod",
        }
    }
}

impl Profile {
    pub fn new(name: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            forwards: Vec::new(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            profiles: vec![Profile::new("Default".into())],
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let config: Self = toml::from_str(&text)?;
                config.validate()?;
                Ok(config)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let config = Self::default();
                config.save(path)?;
                Ok(config)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let mut temp = NamedTempFile::new_in(dir)?;
        temp.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(path)
            .context("Cannot replace configuration file")?;
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1,
            "Unsupported config version {}",
            self.version
        );
        ensure!(!self.profiles.is_empty(), "Keep at least one profile");
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for profile in &self.profiles {
            validate_text("Profile name", &profile.name)?;
            ensure!(
                names.insert(&profile.name),
                "Duplicate profile name: {}",
                profile.name
            );
            ensure!(ids.insert(profile.id), "Duplicate ID: {}", profile.id);
            let mut ports = HashSet::new();
            for f in &profile.forwards {
                ensure!(ids.insert(f.id), "Duplicate ID: {}", f.id);
                validate_text("Name", &f.name)?;
                validate_text("Context", &f.context)?;
                validate_resource("Namespace", &f.namespace, false)?;
                validate_resource("Target", &f.target, true)?;
                ensure!(
                    f.local_port > 0 && f.remote_port > 0,
                    "{}: ports must be 1-65535",
                    f.name
                );
                ensure!(
                    ports.insert(f.local_port),
                    "Port {} already exists in {}",
                    f.local_port,
                    profile.name
                );
            }
        }
        Ok(())
    }
}

fn validate_text(field: &str, text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && !text.contains(char::is_control),
        "{field} is empty or contains control characters"
    );
    Ok(())
}

pub fn validate_resource(field: &str, text: &str, dots: bool) -> Result<()> {
    let valid = text.len() <= 253
        && (dots || !text.contains('.'))
        && text.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        });
    ensure!(valid, "Invalid {field}: {text}");
    Ok(())
}

#[cfg(test)]
pub fn sample() -> Forward {
    Forward {
        id: Uuid::new_v4(),
        name: "API".into(),
        context: "dev cluster".into(),
        namespace: "backend".into(),
        kind: Kind::Service,
        target: "api".into(),
        local_port: 8080,
        remote_port: 80,
        max_retries: default_max_retries(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_forwards_get_restart_defaults_and_invalid_limits_are_rejected() {
        let legacy = r#"
id = "91fb7480-1fde-47a5-b0c1-5ada2210dedd"
name = "api"
context = "dev"
namespace = "backend"
kind = "service"
target = "api"
local_port = 8080
remote_port = 80
"#;
        let f: Forward = toml::from_str(legacy).unwrap();
        assert_eq!(f.max_retries, 3);
        for invalid in ["-1", "256", "1.5"] {
            let text = format!("{legacy}max_retries = {invalid}");
            assert!(toml::from_str::<Forward>(&text).is_err());
        }
    }

    #[test]
    fn round_trip_and_protect_previous_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        let mut config = Config::load(&path).unwrap();
        assert_eq!(config.profiles[0].name, "Default");
        config.profiles[0].forwards.push(sample());
        config.profiles.push(Profile::new("Staging".into()));
        config.profiles[1].forwards.push(sample());
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
        let original = fs::read(&path).unwrap();
        config.profiles[0].forwards.push(sample());
        assert!(config.save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::write(&path, "[broken").unwrap();
        assert!(Config::load(&path).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "[broken");
    }

    #[test]
    fn reject_bad_ports_names_and_duplicate_ids() {
        let mut config = Config::default();
        config.profiles[0].forwards.push(sample());
        config.profiles[0].forwards[0].remote_port = 0;
        assert!(config.validate().is_err());
        config.profiles[0].forwards[0].remote_port = 443;
        config.profiles[0].forwards[0].id = config.profiles[0].id;
        assert!(config.validate().is_err());
        for name in ["", "-bad", "a/B", "../test", "a..b"] {
            assert!(validate_resource("Target", name, true).is_err());
        }
        assert!(validate_resource("Target", "api.v1-0", true).is_ok());
    }
}
