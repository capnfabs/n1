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
    pub http: BTreeMap<String, Http>,
    #[serde(default)]
    pub workers: BTreeMap<String, Worker>,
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
    /// systemd OnCalendar expressions, without a timezone. Without any, the job only runs through `n1 run`.
    #[serde(default)]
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

/// A service that people open by hostname. n1 picks its port and passes it on as $PORT.
///
/// Why there are separate kinds: `decisions/2026-12-30-http-tcp-and-worker-services.md`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Http {
    pub command: String,
    /// First part of the address, as in http://HOSTNAME.local. See `Config::hostnames` for the default.
    pub hostname: Option<String>,
    /// HTTP path that must answer with a status below 400 after a deploy.
    pub health: Option<String>,
    #[serde(default)]
    pub systemd: BTreeMap<String, String>,
}

/// A service that nothing connects to.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    pub command: String,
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
        ensure!(!(self.jobs.is_empty() && self.http.is_empty() && self.workers.is_empty()), "declare at least one job, http service or worker");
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
        for name in self.jobs.keys().chain(self.http.keys()).chain(self.workers.keys()) {
            ensure!(valid_name(name), "{name:?}: {NAME_RULE}");
            ensure!(names.insert(name), "{name:?} is reserved or used twice");
        }
        let extras = (self.jobs.values().map(|j| &j.systemd))
            .chain(self.http.values().map(|h| &h.systemd))
            .chain(self.workers.values().map(|w| &w.systemd));
        for (k, v) in extras.flatten() {
            ensure!(k.chars().all(|c| c.is_ascii_alphanumeric()), "systemd setting {k:?} is not valid");
            ensure!(!v.contains(['\n', '\r', '\0']), "systemd setting {k} must be a single line");
        }
        for (name, j) in &self.jobs {
            single_line(&format!("jobs.{name}.command"), &j.command)?;
            for s in &j.schedule {
                single_line(&format!("jobs.{name}.schedule"), s)?;
            }
        }
        let mut hostnames = BTreeSet::new();
        for (name, h) in &self.http {
            single_line(&format!("http.{name}.command"), &h.command)?;
            if let Some(host) = &h.hostname {
                ensure!(valid_name(host), "http.{name}.hostname {host:?}: {NAME_RULE}, and leave out .local");
                ensure!(hostnames.insert(host), "hostname {host:?} is used twice");
            }
            if let Some(path) = &h.health {
                ensure!(
                    path.starts_with('/') && path.chars().all(|c| c.is_ascii_graphic()),
                    "http.{name}.health must be a path such as /healthz"
                );
            }
        }
        for (name, w) in &self.workers {
            single_line(&format!("workers.{name}.command"), &w.command)?;
        }
        Ok(())
    }

    /// The hostname of every http service. A lone service gets the app's name; with several there is no
    /// obvious default, so each needs its own. `installed` is what the Pi has now, and only makes the
    /// error more helpful: usually the app had one service until this push.
    pub fn hostnames(&self, installed: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
        if self.http.len() == 1 {
            return Ok(self.http.iter().map(|(s, h)| (s.clone(), h.hostname.clone().unwrap_or_else(|| self.name.clone()))).collect());
        }
        let missing: Vec<&String> = self.http.iter().filter(|(_, h)| h.hostname.is_none()).map(|(s, _)| s).collect();
        if missing.is_empty() {
            return Ok(self.http.iter().filter_map(|(s, h)| Some((s.clone(), h.hostname.clone()?))).collect());
        }
        let all: Vec<&str> = self.http.keys().map(String::as_str).collect();
        let mut msg = format!("{} has {} http services ({}), so each needs a `hostname` in deploy.toml.", self.name, all.len(), all.join(", "));
        for s in missing {
            msg += &match installed.get(s) {
                Some(h) => format!("\n  To keep {s} at its current address, add `hostname = \"{h}\"` under [http.{s}]."),
                None => format!("\n  Choose a hostname for {s}, such as `hostname = \"{}-{s}\"`, and add it under [http.{s}].", self.name),
            };
        }
        bail!(msg)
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
        assert!(err(&format!("typo=1\n{MINIMAL}")).contains("typo"));
        assert!(err(&MINIMAL.replace("jobs.tick", "jobs.self-check")).contains("reserved"));
        assert!(err(&MINIMAL.replace("'./tick'", "\"a\\nUser=root\"")).contains("single line"));
        assert!(err(&format!("packages=['-o']\n{MINIMAL}")).contains("package"));
        assert!(err(&format!("secrets=['A']\nenv={{A='1'}}\n{MINIMAL}")).contains("both"));
    }

    const ONE: &str = "name='app'\n[http.web]\ncommand='x'\n";
    const TWO: &str = "name='app'\n[http.web]\ncommand='x'\n[http.admin]\ncommand='y'\n";

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn one_http_service_is_named_after_the_app() {
        let hosts = |t: &str| Config::parse(t).unwrap().hostnames(&map(&[])).unwrap();
        assert_eq!(hosts(ONE), map(&[("web", "app")]));
        assert_eq!(hosts(&format!("{ONE}hostname='other'")), map(&[("web", "other")]));
        assert_eq!(hosts(&format!("{ONE}[workers.w]\ncommand='w'")), map(&[("web", "app")]));
        assert!(hosts(MINIMAL).is_empty());
    }

    #[test]
    fn several_http_services_need_hostnames() {
        let e = |installed| Config::parse(TWO).unwrap().hostnames(&map(installed)).unwrap_err().to_string();
        let first_time = e(&[]);
        assert!(first_time.contains("Choose a hostname for web") && first_time.contains("Choose a hostname for admin"), "{first_time}");
        let grown = e(&[("web", "shop")]);
        assert!(grown.contains("keep web at its current address, add `hostname = \"shop\"` under [http.web]"), "{grown}");
        assert!(grown.contains("Choose a hostname for admin"), "{grown}");
        let named = TWO.replace("'x'", "'x'\nhostname='app'").replace("'y'", "'y'\nhostname='app-admin'");
        assert_eq!(Config::parse(&named).unwrap().hostnames(&map(&[])).unwrap(), map(&[("web", "app"), ("admin", "app-admin")]));
    }

    #[test]
    fn rejects_bad_services() {
        assert!(err(&format!("{ONE}hostname='app.local'")).contains("leave out .local"));
        assert!(err(&TWO.replace("'x'", "'x'\nhostname='a'").replace("'y'", "'y'\nhostname='a'")).contains("used twice"));
        assert!(err(&format!("{ONE}port=8101")).contains("port"));
        assert!(err(&format!("{ONE}[workers.w]\ncommand='w'\nhealth='/'")).contains("health"));
        assert!(err(&format!("{ONE}[workers.web]\ncommand='w'")).contains("used twice"));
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
