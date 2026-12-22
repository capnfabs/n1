//! `deploy.toml`: what an app needs from the Pi.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Job name used for the generated post-deploy check.
pub const SELF_CHECK: &str = "self-check";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub name: String,
    /// SSH destination; overrides the default in ~/.config/n1/config.toml.
    pub host: Option<String>,
    /// Shell command run on the Mac before every push.
    pub test: Option<String>,
    /// Command run on the Pi after installing; failure rolls back.
    pub check: Option<String>,
    pub runtime: Option<Runtime>,
    #[serde(default = "default_requirements")]
    pub requirements: String,
    /// Shell command run on the Pi, as the app's user, in the new release folder.
    pub build: Option<String>,
    #[serde(default)]
    pub packages: Vec<String>,
    /// Whether the app may contact addresses outside the local network.
    #[serde(default)]
    pub internet: bool,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    /// Names that must be present in ~/.config/n1/<name>.env.
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub jobs: BTreeMap<String, Job>,
    #[serde(default)]
    pub services: BTreeMap<String, Service>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Python,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub command: String,
    /// systemd OnCalendar expressions, without a timezone.
    pub schedule: Vec<String>,
    /// Random delay added to each start, in seconds.
    #[serde(default)]
    pub jitter: u32,
    #[serde(default = "default_timeout")]
    pub timeout: u32,
    /// Run once after boot if a scheduled run was missed while the Pi was off.
    #[serde(default)]
    pub catch_up: bool,
    /// Extra [Service] settings.
    #[serde(default)]
    pub systemd: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub command: String,
    /// TCP port, opened to the local network and passed to the app as $PORT.
    pub port: Option<u16>,
    /// HTTP path that must answer with a status below 400 after a deploy.
    pub health: Option<String>,
    #[serde(default)]
    pub systemd: BTreeMap<String, String>,
}

fn default_requirements() -> String {
    "requirements.txt".into()
}
fn default_timezone() -> String {
    "Europe/Berlin".into()
}
fn default_timeout() -> u32 {
    300
}

/// Lowercase letters, digits and inner dashes. Safe in paths, unit names and user names.
pub fn valid_name(s: &str) -> bool {
    s.len() <= 24
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && !s.ends_with('-')
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_env_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn single_line(what: &str, s: &str) -> Result<()> {
    ensure!(!s.trim().is_empty(), "{what} is empty");
    ensure!(!s.contains(['\n', '\r', '\0']), "{what} must be a single line");
    Ok(())
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Config = toml::from_str(text).context("deploy.toml is not valid")?;
        cfg.validate().context("deploy.toml is not valid")?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        const NAME_RULE: &str = "use lowercase letters, digits and dashes, at most 24 characters";
        ensure!(valid_name(&self.name), "name {:?}: {NAME_RULE}", self.name);
        ensure!(self.name != "n1", "the name \"n1\" is reserved");
        ensure!(!(self.jobs.is_empty() && self.services.is_empty()), "declare at least one job or service");
        single_line("timezone", &self.timezone)?;
        for p in &self.packages {
            ensure!(
                p.starts_with(|c: char| c.is_ascii_alphanumeric())
                    && p.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)),
                "package name {p:?} is not valid"
            );
        }
        for k in self.env.keys().chain(&self.secrets) {
            ensure!(valid_env_name(k), "environment name {k:?} is not valid");
            ensure!(!["HOME", "TZ", "PORT"].contains(&k.as_str()), "{k} is set by n1 itself");
        }
        for (k, v) in &self.env {
            ensure!(!self.secrets.contains(k), "{k} is in both env and secrets");
            ensure!(!v.contains(['\n', '\r', '\0']), "env {k} must be a single line");
        }
        if let Some(c) = &self.check {
            single_line("check", c)?;
        }
        let mut names = BTreeSet::from([SELF_CHECK]);
        for name in self.jobs.keys().chain(self.services.keys()) {
            ensure!(valid_name(name), "{name:?}: {NAME_RULE}");
            ensure!(names.insert(name), "{name:?} is reserved or used twice");
        }
        let extras = self.jobs.values().map(|j| &j.systemd).chain(self.services.values().map(|s| &s.systemd));
        for (k, v) in extras.flatten() {
            ensure!(k.chars().all(|c| c.is_ascii_alphanumeric()), "systemd setting {k:?} is not valid");
            ensure!(!v.contains(['\n', '\r', '\0']), "systemd setting {k} must be a single line");
        }
        for (name, j) in &self.jobs {
            single_line(&format!("jobs.{name}.command"), &j.command)?;
            ensure!(!j.schedule.is_empty(), "jobs.{name}.schedule is empty");
            for s in &j.schedule {
                single_line(&format!("jobs.{name}.schedule"), s)?;
            }
        }
        let mut ports = BTreeSet::new();
        for (name, s) in &self.services {
            single_line(&format!("services.{name}.command"), &s.command)?;
            if let Some(p) = s.port {
                ensure!(p >= 1024, "services.{name}.port must be 1024 or higher");
                ensure!(ports.insert(p), "port {p} is used twice");
            }
            match (&s.health, s.port) {
                (Some(_), None) => bail!("services.{name}.health needs a port"),
                (Some(h), _) => ensure!(
                    h.starts_with('/') && h.chars().all(|c| c.is_ascii_graphic()),
                    "services.{name}.health must be a path such as /healthz"
                ),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn ports(&self) -> Vec<u16> {
        self.services.values().filter_map(|s| s.port).collect()
    }
}

/// Picks the declared secrets out of an env file. Only these are sent to the Pi.
pub fn select_secrets(text: &str, wanted: &[String]) -> Result<String> {
    let mut found = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (k, v) = line.split_once('=').with_context(|| "secrets file has a line without '='")?;
        found.insert(k.trim().to_string(), v.trim().to_string());
    }
    let mut out = String::new();
    for k in wanted {
        match found.get(k) {
            Some(v) if !v.is_empty() => out += &format!("{k}={v}\n"),
            _ => bail!("secret {k} is missing"),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = "name='app'\n[jobs.tick]\ncommand='./tick'\nschedule=['hourly']\n";

    fn err(text: &str) -> String {
        format!("{:#}", Config::parse(text).unwrap_err())
    }

    #[test]
    fn minimal_defaults() {
        let c = Config::parse(MINIMAL).unwrap();
        assert!(!c.internet);
        assert_eq!(c.timezone, "Europe/Berlin");
        assert_eq!(c.jobs["tick"].timeout, 300);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(err("name='app'").contains("at least one"));
        assert!(err(&MINIMAL.replace("'app'", "'../x'")).contains("lowercase"));
        assert!(err(&MINIMAL.replace("'app'", "'n1'")).contains("reserved"));
        assert!(err(&format!("typo=1\n{MINIMAL}")).contains("typo"));
        assert!(err(&MINIMAL.replace("jobs.tick", "jobs.self-check")).contains("reserved"));
        assert!(err(&MINIMAL.replace("'./tick'", "\"a\\nUser=root\"")).contains("single line"));
        assert!(err(&format!("packages=['-o']\n{MINIMAL}")).contains("package"));
        assert!(err(&format!("secrets=['A']\nenv={{A='1'}}\n{MINIMAL}")).contains("both"));
    }

    #[test]
    fn rejects_port_problems() {
        let two = "name='a'\n[services.x]\ncommand='x'\nport=8101\n[services.y]\ncommand='y'\nport=PORT\n";
        assert!(err(&two.replace("PORT", "8101")).contains("used twice"));
        assert!(err(&two.replace("PORT", "80")).contains("1024"));
        assert_eq!(Config::parse(&two.replace("PORT", "8102")).unwrap().ports(), [8101, 8102]);
    }

    #[test]
    fn secrets_are_filtered_and_required() {
        let file = "# hi\nexport A=1\nB=\"x y\"\nUNRELATED=z\nEMPTY=\n";
        assert_eq!(select_secrets(file, &["B".into(), "A".into()]).unwrap(), "B=\"x y\"\nA=1\n");
        for missing in ["EMPTY", "C"] {
            let e = select_secrets(file, &[missing.into()]).unwrap_err().to_string();
            assert!(e.contains(missing));
        }
    }
}
