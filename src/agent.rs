//! The half of n1 that runs as root on the Pi.
//!
//! Operations run detached from SSH (see `start`), so a dropped connection can't interrupt them.
//! The client reads progress with `follow`, which it can call again after reconnecting.
use crate::config::{Config, Runtime, SELF_CHECK};
use crate::proxy::{self, Site};
use crate::tailscale::{self, Tailnet};
use crate::{firewall, units};
use anyhow::{Context, Result, bail, ensure};
use clap::{Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const UNITS: &str = "/etc/systemd/system";
const APPS: &str = "/opt/n1/apps";
const RECORDS: &str = "/etc/n1/apps";
const SECRETS: &str = "/etc/n1/secrets";
const OPS: &str = "/var/lib/n1/ops";
const FIREWALL: &str = "/etc/n1/firewall.nft";
const FIREWALL_UNIT: &str = "n1firewall.service";
const FIREWALL_REVERT: &str = "n1firewall-revert";
const HOST: &str = "/etc/n1/host.json";
const PROXY: &str = "/etc/n1/nginx.conf";
const PROXY_UNIT: &str = "n1proxy.service";
const NAMES: &str = "/etc/n1/names";
const NAMES_SCRIPT: &str = "/etc/n1/publish-names.sh";
const NAMES_UNIT: &str = "n1names.service";
const DNS: &str = "/etc/n1/dnsmasq.conf";
const DNS_UNIT: &str = "n1dns.service";
const KEEP_RELEASES: usize = 3;
const CHROME: &str = "google-chrome-stable";

#[derive(Subcommand)]
pub enum AgentCmd {
    /// Start an operation detached from this SSH session
    Start { id: String, #[command(subcommand)] op: Op },
    /// Print an operation's output until it ends; exits with its result
    Follow { id: String, #[arg(default_value_t = 0)] offset: u64 },
    #[command(hide = true)]
    Exec { id: String, #[command(subcommand)] op: Op },
    Status { app: Option<String> },
    ConfirmFirewall,
    /// Check the setting that the user made in their Tailscale account; prints the Pi's name
    CheckTailscale,
}

#[derive(Subcommand)]
pub enum Op {
    Install { bundle: PathBuf, #[arg(long)] commit: String, #[arg(long)] paused: bool },
    Rollback { app: String, #[arg(long)] to: Option<String> },
    Uninstall { app: String, #[arg(long)] purge: bool },
    Pause { app: String },
    Resume { app: String },
    Run { app: String, job: String },
    HostSetup,
    EnableFeature { feature: Feature },
}

/// Optional parts of the host setup.
#[derive(Clone, Copy, ValueEnum)]
pub enum Feature {
    Tailscale,
}

/// What n1 knows about the Pi itself.
#[derive(Serialize, Deserialize, Default)]
struct Host {
    /// Set once the Tailscale feature is on.
    tailscale: Option<Tailnet>,
}

/// What n1 knows about an installed app.
#[derive(Serialize, Deserialize, Clone)]
struct Record {
    app: String,
    /// Active release: a folder name under the app's releases.
    active: String,
    paused: bool,
    /// The http services, by name.
    #[serde(default)]
    http: BTreeMap<String, Site>,
    packages: Vec<String>,
}

pub fn main(cmd: AgentCmd) -> Result<i32> {
    match cmd {
        AgentCmd::Start { id, .. } => start(&id).map(|_| 0),
        AgentCmd::Follow { id, offset } => follow(&id, offset),
        AgentCmd::Exec { id, op } => {
            let result = exec(op);
            if let Err(e) = &result {
                println!("error: {e:#}");
            }
            let code = result.is_err() as i32;
            write_file(&op_dir(&id)?.join("result"), &code.to_string(), 0o644)?;
            Ok(code)
        }
        AgentCmd::Status { app } => status(app.as_deref()).map(|_| 0),
        AgentCmd::ConfirmFirewall => {
            ensure!(Path::new(FIREWALL).exists(), "the firewall was already turned off again; repeat `n1 host setup`");
            succeeds("systemctl", &["stop", &format!("{FIREWALL_REVERT}.timer")]); // not there when repeating the setup
            run("systemctl", &["enable", "--quiet", FIREWALL_UNIT])?;
            Ok(0)
        }
        AgentCmd::CheckTailscale => check_tailscale().map(|_| 0),
    }
}

// --- small helpers -----------------------------------------------------------

fn run(program: &str, args: &[&str]) -> Result<()> {
    let st = Command::new(program).args(args).stdin(Stdio::null()).status().with_context(|| format!("can't run {program}"))?;
    ensure!(st.success(), "`{program} {}` failed", args.join(" "));
    Ok(())
}

fn output(program: &str, args: &[&str]) -> Result<String> {
    let o = Command::new(program).args(args).stdin(Stdio::null()).output().with_context(|| format!("can't run {program}"))?;
    ensure!(o.status.success(), "`{program} {}` failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn succeeds(program: &str, args: &[&str]) -> bool {
    output(program, args).is_ok()
}

/// Atomic, and never readable with looser permissions than `mode`.
fn write_file(path: &Path, text: &str, mode: u32) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".n1tmp");
    let tmp = PathBuf::from(tmp);
    let _ = fs::remove_file(&tmp);
    let mut f = File::create_new(&tmp).with_context(|| format!("can't write {}", tmp.display()))?;
    f.set_permissions(fs::Permissions::from_mode(mode))?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn make_dir(path: impl AsRef<Path>, mode: u32) -> Result<()> {
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn remove_dir(path: impl AsRef<Path>) -> Result<()> {
    match fs::remove_dir_all(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("can't delete {}", path.as_ref().display())),
        _ => Ok(()),
    }
}

fn check_app_name(app: &str) -> Result<()> {
    ensure!(crate::config::valid_name(app), "{app:?} is not a valid app name");
    Ok(())
}

// --- detached operations -----------------------------------------------------

fn op_dir(id: &str) -> Result<PathBuf> {
    ensure!(!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "bad operation id");
    Ok(Path::new(OPS).join(id))
}

fn start(id: &str) -> Result<()> {
    let dir = op_dir(id)?;
    make_dir(OPS, 0o700)?;
    let mut old: Vec<_> = fs::read_dir(OPS)?.flatten().map(|e| e.path()).collect();
    old.sort();
    for d in old.iter().rev().skip(20) {
        remove_dir(d)?;
    }
    if dir.exists() {
        return Ok(()); // the client retried after losing the reply
    }
    fs::create_dir(&dir)?;
    let log = dir.join("log");
    File::create(&log)?;
    let exe = std::env::current_exe()?;
    // Same arguments, with `start` replaced by `exec`.
    let rest: Vec<String> = std::env::args().skip(3).collect();
    let append = format!("append:{}", log.display());
    let st = Command::new("systemd-run")
        .args(["--quiet", "--collect", &format!("--unit=n1op-{id}")])
        .args(["-p", &format!("StandardOutput={append}"), "-p", &format!("StandardError={append}")])
        .arg("--setenv=PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .arg(exe)
        .args(["agent", "exec"])
        .args(rest)
        .status()?;
    ensure!(st.success(), "can't start the operation");
    Ok(())
}

fn follow(id: &str, offset: u64) -> Result<i32> {
    let dir = op_dir(id)?;
    let mut log = File::open(dir.join("log")).context("unknown operation")?;
    log.seek(SeekFrom::Start(offset))?;
    let mut out = std::io::stdout();
    let mut last_alive = Instant::now();
    loop {
        // Read the state before the log, so output written just before the end isn't missed.
        let result = fs::read_to_string(dir.join("result")).ok();
        let alive = result.is_some() || succeeds("systemctl", &["is-active", "--quiet", &format!("n1op-{id}")]);
        let mut buf = Vec::new();
        log.read_to_end(&mut buf)?;
        out.write_all(&buf)?;
        out.flush()?;
        if let Some(r) = result {
            return Ok(r.trim().parse().unwrap_or(1));
        }
        if alive {
            last_alive = Instant::now();
        }
        // systemd doesn't answer while it is being updated, so one failed check means nothing.
        if last_alive.elapsed() > Duration::from_secs(20) && !dir.join("result").exists() {
            bail!("the operation stopped without a result; check `journalctl -u n1op-{id}` on the Pi");
        }
        sleep(Duration::from_millis(250));
    }
}

fn exec(op: Op) -> Result<()> {
    let Op::Install { bundle, .. } = &op else { return exec_locked(op) };
    let bundle = bundle.clone();
    let result = exec_locked(op);
    let cleanup = remove_dir(&bundle); // whatever happened: it holds secrets
    result.and(cleanup)
}

fn exec_locked(op: Op) -> Result<()> {
    let lock = File::create("/run/n1.lock")?;
    if lock.try_lock().is_err() {
        println!("Waiting for another n1 operation to finish");
        lock.lock()?;
    }
    if !matches!(op, Op::HostSetup) {
        ensure!(Path::new(FIREWALL).exists(), "this machine isn't set up yet; run `n1 host setup` first");
    }
    match op {
        Op::Install { bundle, commit, paused } => install(&bundle, &commit, paused),
        Op::Rollback { app, to } => rollback(&app, to),
        Op::Uninstall { app, purge } => uninstall(&app, purge),
        Op::Pause { app } => set_paused(&app, true),
        Op::Resume { app } => set_paused(&app, false),
        Op::Run { app, job } => run_job(&app, &job),
        Op::HostSetup => host_setup(),
        Op::EnableFeature { feature: Feature::Tailscale } => enable_tailscale(),
    }
}

// --- records and paths -------------------------------------------------------

fn record_path(app: &str) -> PathBuf {
    Path::new(RECORDS).join(format!("{app}.json"))
}
fn releases_dir(app: &str) -> PathBuf {
    Path::new(APPS).join(app).join("releases")
}
fn release_dir(app: &str, id: &str) -> PathBuf {
    releases_dir(app).join(id)
}
fn secrets_file(app: &str, id: &str) -> PathBuf {
    Path::new(SECRETS).join(app).join(format!("{id}.env"))
}

fn load_record(app: &str) -> Result<Option<Record>> {
    check_app_name(app)?;
    match fs::read_to_string(record_path(app)) {
        Ok(t) => Ok(Some(serde_json::from_str(&t)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn require_record(app: &str) -> Result<Record> {
    load_record(app)?.with_context(|| format!("{app} is not installed"))
}
fn save_record(r: &Record) -> Result<()> {
    write_file(&record_path(&r.app), &serde_json::to_string_pretty(r)?, 0o644)
}
fn all_records() -> Result<Vec<Record>> {
    let mut out = Vec::new();
    for e in fs::read_dir(RECORDS).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "json") {
            out.push(serde_json::from_str(&fs::read_to_string(e.path())?)?);
        }
    }
    out.sort_by(|a: &Record, b| a.app.cmp(&b.app));
    Ok(out)
}
/// Release folder names start with a timestamp, so they sort by age.
fn releases(app: &str) -> Vec<String> {
    let mut v: Vec<String> =
        fs::read_dir(releases_dir(app)).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into()).collect();
    v.sort();
    v
}
fn release_config(app: &str, id: &str) -> Result<Config> {
    let p = release_dir(app, id).join("deploy.toml");
    Config::parse(&fs::read_to_string(&p).with_context(|| format!("can't read {}", p.display()))?)
}

// --- install -----------------------------------------------------------------

fn install(bundle: &Path, commit: &str, paused: bool) -> Result<()> {
    let cfg = Config::parse(&fs::read_to_string(bundle.join("deploy.toml"))?)?;
    let app = cfg.name.as_str();
    let previous = load_record(app)?;

    let http = assign_sites(&cfg, previous.as_ref())?;
    install_packages(&cfg)?;
    create_user(app)?;
    apply_firewall(&load_host()?)?; // it lists all app users, and this one is about to build

    let short: String = commit.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(24).collect();
    let id = format!("{}-{short}", output("date", &["-u", "+%Y%m%d%H%M%S"])?);
    println!("Building release {id}");
    let result = build(&cfg, bundle, &id).and_then(|_| {
        let paused = paused || previous.as_ref().is_some_and(|r| r.paused);
        let next = Record { app: app.into(), active: id.clone(), paused, http, packages: cfg.packages.clone() };
        switch(&next, previous.as_ref())
    });
    if let Err(e) = result {
        remove_release(app, &id)?;
        return Err(e);
    }

    let old: Vec<String> = releases(app).into_iter().rev().filter(|r| *r != id).skip(KEEP_RELEASES - 1).collect();
    for r in old {
        remove_release(app, &r)?;
    }
    Ok(())
}

/// Checks the hostnames of an app's http services, and picks their ports.
fn assign_sites(cfg: &Config, current: Option<&Record>) -> Result<BTreeMap<String, Site>> {
    let none = BTreeMap::new();
    let current = current.map_or(&none, |r| &r.http);
    let hostnames = cfg.hostnames(&current.iter().map(|(s, site)| (s.clone(), site.hostname.clone())).collect())?;
    if hostnames.is_empty() {
        return Ok(BTreeMap::new());
    }
    ensure!(unit_exists(PROXY_UNIT), "this machine was set up by an older n1, without hostnames; run `n1 host setup` again");

    let others: Vec<Record> = all_records()?.into_iter().filter(|r| r.app != cfg.name).collect();
    let sites = || others.iter().flat_map(|r| r.http.values().map(move |s| (r, s)));
    let taken = sites().map(|(r, s)| (s.hostname.clone(), r.app.clone())).collect();
    proxy::check_clashes(&cfg.name, hostnames.values(), &taken, &pi_name()?)?;
    for h in hostnames.values().filter(|h| !current.values().any(|s| s.hostname == **h)) {
        // An unused name isn't answered at all, so this takes the full 2 seconds.
        if let Ok(answer) = output("timeout", &["2", "avahi-resolve", "-n", &format!("{h}.local")])
            && !answer.is_empty()
        {
            let address = answer.split_whitespace().last().unwrap_or_default();
            bail!("another device on the network is already called {h}.local ({address}); set another `hostname` in deploy.toml");
        }
    }
    proxy::assign(hostnames, current, &sites().map(|(_, s)| s.port).collect(), port_open)
}

fn remove_release(app: &str, id: &str) -> Result<()> {
    remove_dir(release_dir(app, id))?;
    let _ = fs::remove_file(secrets_file(app, id));
    Ok(())
}

fn create_user(app: &str) -> Result<()> {
    let user = units::user(app);
    let data = units::data_dir(app);
    if !succeeds("id", &[&user]) {
        ensure!(!Path::new(&data).exists(), "{data} already exists and doesn't belong to n1; rename the app");
        run("useradd", &["--system", "--user-group", "--no-create-home", "--home-dir", &data, "--shell", "/usr/sbin/nologin", &user])?;
    } else if let Ok(m) = fs::metadata(&data) {
        ensure!(m.uid().to_string() == output("id", &["-u", &user])?, "{data} doesn't belong to {user}; rename the app");
    }
    make_dir(Path::new(APPS).join(app), 0o750)?;
    run("chgrp", &[&user, &format!("{APPS}/{app}")])
}

fn build(cfg: &Config, bundle: &Path, id: &str) -> Result<()> {
    let app = cfg.name.as_str();
    let user = units::user(app);
    let dir = release_dir(app, id);
    let path = dir.to_str().context("bad path")?;
    let cache = format!("{APPS}/{app}/cache");
    make_dir(&dir, 0o755)?;
    make_dir(&cache, 0o700)?;
    run("tar", &["-xf", bundle.join("app.tar").to_str().context("bad path")?, "-C", path, "--no-same-owner"])?;
    fs::copy(bundle.join("deploy.toml"), dir.join("deploy.toml"))?;
    make_dir(Path::new(SECRETS).join(app), 0o700)?;
    write_file(&secrets_file(app, id), &fs::read_to_string(bundle.join("secrets.env"))?, 0o600)?;

    let owner = format!("{user}:{user}");
    run("chown", &["-R", &owner, path, &cache])?;
    let as_user = |script: &str| -> Result<()> {
        let st = Command::new("runuser")
            .args(["-u", &user, "--", "env", "-i"])
            .args([&format!("HOME={cache}"), "LANG=C.UTF-8", &format!("PATH={path}/.venv/bin:/usr/local/bin:/usr/bin:/bin")])
            .args(["sh", "-ec", script])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .status()?;
        ensure!(st.success(), "build step failed: {script}");
        Ok(())
    };
    if cfg.runtime == Some(Runtime::Python) {
        as_user("python3 -m venv .venv")?;
        if dir.join(&cfg.requirements).exists() {
            as_user(&format!(".venv/bin/pip install --quiet --disable-pip-version-check -r '{}'", cfg.requirements.replace('\'', "'\\''")))?;
        }
    }
    if let Some(b) = &cfg.build {
        as_user(b)?;
    }
    // The running app can read its code but not change it.
    run("chown", &["-R", &format!("root:{user}"), path])?;
    run("chmod", &["-R", "u+rwX,g+rX,go-w,o-rwx", path])
}

fn installed_package(p: &str) -> bool {
    output("dpkg-query", &["-W", "-f", "${db:Status-Abbrev}", p]).is_ok_and(|s| s.starts_with("ii"))
}

fn apt(args: &[&str]) -> Result<()> {
    let mut a = vec!["DEBIAN_FRONTEND=noninteractive", "apt-get", "-qq", "-o", "DPkg::Lock::Timeout=900", "-o", "Dpkg::Use-Pty=0"];
    a.extend(args);
    output("env", &a).map(drop) // very chatty, so only shown on failure
}

/// Installs the packages that aren't there yet.
fn install_missing(packages: &[&str]) -> Result<()> {
    let missing: Vec<&str> = packages.iter().copied().filter(|p| !installed_package(p)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    println!("Installing packages: {}", missing.join(", "));
    apt(&["update"])?;
    apt(&[&["install", "-y", "--no-install-recommends"], &missing[..]].concat())
}

fn install_packages(cfg: &Config) -> Result<()> {
    let mut wanted = cfg.packages.clone();
    if cfg.runtime == Some(Runtime::Python) {
        wanted.push("python3-venv".into());
    }
    wanted.retain(|p| !installed_package(p));
    if wanted.is_empty() {
        return Ok(());
    }
    println!("Installing packages: {}", wanted.join(", "));
    apt(&["update"])?;
    if wanted.iter().any(|p| p == CHROME) {
        wanted.retain(|p| p != CHROME);
        install_chrome()?;
    }
    if !wanted.is_empty() {
        let mut args = vec!["install", "-y", "--no-install-recommends"];
        args.extend(wanted.iter().map(String::as_str));
        apt(&args)?;
    }
    Ok(())
}

/// Chrome isn't in Ubuntu's archive. Google's package adds its own apt source, and the
/// extra setting lets Ubuntu's automatic updates use it.
fn install_chrome() -> Result<()> {
    let arch = output("dpkg", &["--print-architecture"])?;
    if !installed_package("curl") {
        apt(&["install", "-y", "curl", "ca-certificates"])?;
    }
    let deb = "/var/cache/apt/archives/n1-chrome.deb";
    let url = format!("https://dl.google.com/linux/direct/google-chrome-stable_current_{arch}.deb");
    run("curl", &["-fsSL", "--retry", "3", "-o", deb, &url])?;
    let result = apt(&["install", "-y", deb]);
    let _ = fs::remove_file(deb);
    result?;
    auto_update("google-chrome", "dl.google.com")
}

/// Lets Ubuntu's automatic updates use an extra apt source.
fn auto_update(name: &str, site: &str) -> Result<()> {
    write_file(
        Path::new(&format!("/etc/apt/apt.conf.d/52n1-{name}")),
        &format!("// Installed by n1: include {name} in automatic updates.\nUnattended-Upgrade::Origins-Pattern {{ \"site={site}\"; }};\n"),
        0o644,
    )
}

// --- activating releases -----------------------------------------------------

/// Installed units of an app, with their text.
fn installed_units(app: &str) -> Result<BTreeMap<String, String>> {
    let p = units::prefix(app);
    let mut out = BTreeMap::new();
    for e in fs::read_dir(UNITS)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with(&p) && (n.ends_with(".service") || n.ends_with(".timer")) {
            out.insert(n, fs::read_to_string(e.path())?);
        }
    }
    Ok(out)
}

fn systemctl(verb: &[&str], units: &[&str]) -> Result<()> {
    if units.is_empty() {
        return Ok(());
    }
    run("systemctl", &[verb, units].concat())
}

/// Stops the app. Running jobs may finish; they are not killed.
fn quiesce(app: &str) -> Result<()> {
    let all = installed_units(app)?;
    let own = units::startable(&all);
    systemctl(&["stop"], &own)?;
    let deadline = Instant::now() + Duration::from_secs(900);
    let mut announced = false;
    for job in all.keys().filter(|u| u.ends_with(".service") && !own.contains(&u.as_str())) {
        while matches!(output("systemctl", &["show", "-P", "ActiveState", job])?.as_str(), "activating" | "active" | "deactivating") {
            if !announced {
                println!("Waiting for {job} to finish");
                announced = true;
            }
            ensure!(Instant::now() < deadline, "{job} is still running after 15 minutes");
            sleep(Duration::from_millis(500));
        }
    }
    Ok(())
}

/// Makes `next` the active release. On failure, goes back to `previous`.
fn switch(next: &Record, previous: Option<&Record>) -> Result<()> {
    verify(&render_units(next)?)?; // nothing has been touched yet, so there's nothing to restore
    let Err(e) = activate(next, true) else {
        println!("{} is on release {}{}", next.app, next.active, if next.paused { " (paused)" } else { "" });
        for (service, site) in &next.http {
            println!("{service}: {}", urls(site)?);
        }
        return Ok(());
    };
    println!("Failed: {e:#}");
    match previous {
        Some(p) => {
            println!("Restoring release {}", p.active);
            activate(p, false).context("RESTORING ALSO FAILED")?;
            bail!("deploy failed; release {} is active again", p.active)
        }
        None => {
            remove_units(&next.app)?;
            let _ = fs::remove_file(record_path(&next.app));
            apply_network()?;
            bail!("deploy failed; there was no earlier release, so nothing is active")
        }
    }
}

fn render_units(r: &Record) -> Result<BTreeMap<String, String>> {
    let (dir, secrets) = (release_dir(&r.app, &r.active), secrets_file(&r.app, &r.active));
    let cfg = release_config(&r.app, &r.active)?;
    Ok(units::render(&cfg, &dir.to_string_lossy(), &secrets.to_string_lossy(), &r.http.iter().map(|(s, site)| (s.clone(), site.port)).collect()))
}

fn activate(r: &Record, checks: bool) -> Result<()> {
    let app = r.app.as_str();
    let cfg = release_config(app, &r.active)?;
    let wanted = render_units(r)?;

    quiesce(app)?;
    let old = units::stale(&installed_units(app)?, &wanted);
    if !old.is_empty() {
        println!("Removing {}", old.join(", "));
        delete_units(&old)?;
    }
    for (name, text) in &wanted {
        write_file(&Path::new(UNITS).join(name), text, 0o644)?;
    }
    run("systemctl", &["daemon-reload"])?;
    save_record(r)?;
    apply_network()?;

    if checks && cfg.check.is_some() {
        println!("Running the app's check");
        start_and_show(&units::unit(app, SELF_CHECK, "service")).context("the app's check failed")?;
    }
    let own = units::startable(&wanted);
    if r.paused {
        return systemctl(&["disable", "--quiet"], &own);
    }
    systemctl(&["enable", "--quiet"], &own)?;
    systemctl(&["restart"], &own)?;
    if checks { health(&cfg, r) } else { Ok(()) }
}

/// Lets systemd check the units before anything is touched.
fn verify(wanted: &BTreeMap<String, String>) -> Result<()> {
    let tmp = PathBuf::from("/run/n1-verify");
    remove_dir(&tmp)?;
    make_dir(&tmp, 0o700)?;
    let mut paths = Vec::new();
    for (name, text) in wanted {
        write_file(&tmp.join(name), text, 0o644)?;
        paths.push(tmp.join(name).to_string_lossy().into_owned());
    }
    let mut args = vec!["verify", "--man=no", "--recursive-errors=no"];
    args.extend(paths.iter().map(String::as_str));
    let o = Command::new("systemd-analyze").args(args).output()?;
    remove_dir(&tmp)?;
    let stderr = String::from_utf8_lossy(&o.stderr);
    // A bad schedule or unknown setting is only a warning to systemd; here it is an error.
    let problems: Vec<&str> = stderr.lines().filter(|l| l.contains("/run/n1-verify/") || (!o.status.success() && l.contains("n1-"))).collect();
    ensure!(o.status.success() && problems.is_empty(), "systemd rejected the generated units:\n{}", if problems.is_empty() { stderr.trim().to_string() } else { problems.join("\n") });
    Ok(())
}

/// Starts a one-shot unit, waits for it, and prints what it logged.
fn start_and_show(unit: &str) -> Result<()> {
    // systemd forgets a finished unit's invocation id, so remember where the journal was instead.
    let tail = output("journalctl", &["-n", "1", "-o", "cat", "--show-cursor"])?;
    let cursor = tail.lines().find_map(|l| l.strip_prefix("-- cursor: ")).context("can't read the journal")?;
    let ok = succeeds("systemctl", &["start", unit]);
    run("journalctl", &["--sync"])?;
    let from = format!("--after-cursor={cursor}");
    let _ = run("journalctl", &["--quiet", "--no-pager", "-o", "cat", &from, &format!("_SYSTEMD_UNIT={unit}")]);
    ensure!(ok, "{unit} failed");
    Ok(())
}

fn port_open(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(1)).is_ok()
}

fn http_status(port: u16, path: &str) -> Result<u16> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(2))?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(s, "GET {path} HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut buf = [0u8; 12]; // "HTTP/1.x NNN"
    s.read_exact(&mut buf)?;
    Ok(std::str::from_utf8(&buf[9..])?.parse()?)
}

fn health(cfg: &Config, r: &Record) -> Result<()> {
    for name in cfg.http.keys().chain(cfg.workers.keys()) {
        let unit = units::unit(&cfg.name, name, "service");
        let deadline = Instant::now() + Duration::from_secs(30);
        let healthy = || match (r.http.get(name), cfg.http.get(name).and_then(|h| h.health.as_ref())) {
            (Some(site), Some(path)) => http_status(site.port, path).is_ok_and(|s| s < 400),
            (Some(site), None) => port_open(site.port),
            _ => true,
        };
        sleep(Duration::from_secs(2)); // long enough to notice an immediate crash
        while !(succeeds("systemctl", &["is-active", "--quiet", &unit]) && healthy()) {
            let restarts: u32 = output("systemctl", &["show", "-P", "NRestarts", &unit])?.parse().unwrap_or(0);
            if restarts >= 2 || Instant::now() > deadline {
                let _ = run("journalctl", &["--no-pager", "-o", "cat", "-n", "20", "-u", &unit]);
                bail!("{unit} is not healthy{}", if restarts >= 2 { "; it keeps crashing" } else { " after 30 seconds" });
            }
            sleep(Duration::from_millis(500));
        }
        println!("{name} is healthy");
    }
    Ok(())
}

fn delete_units(names: &[String]) -> Result<()> {
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    systemctl(&["disable", "--quiet", "--now"], &refs)?;
    for n in names {
        fs::remove_file(Path::new(UNITS).join(n))?;
        // Remembered last run of catch_up jobs
        let _ = fs::remove_file(format!("/var/lib/systemd/timers/stamp-{n}"));
    }
    run("systemctl", &["daemon-reload"])?;
    for n in names {
        succeeds("systemctl", &["reset-failed", n]); // fails if there was nothing to reset
    }
    Ok(())
}

fn remove_units(app: &str) -> Result<()> {
    quiesce(app)?;
    let all: Vec<String> = installed_units(app)?.into_keys().collect();
    if all.is_empty() { Ok(()) } else { delete_units(&all) }
}

// --- other operations --------------------------------------------------------

fn rollback(app: &str, to: Option<String>) -> Result<()> {
    let current = require_record(app)?;
    let all = releases(app);
    let target = match to {
        Some(t) => all.into_iter().find(|r| *r == t).with_context(|| format!("there is no release {t}"))?,
        None => all.into_iter().rev().find(|r| *r < current.active).context("there is no older release")?,
    };
    let cfg = release_config(app, &target)?;
    let http = assign_sites(&cfg, Some(&current))?;
    let next = Record { active: target, http, packages: cfg.packages, ..current.clone() };
    switch(&next, Some(&current))
}

fn uninstall(app: &str, purge: bool) -> Result<()> {
    check_app_name(app)?;
    let record = load_record(app)?;
    let user = units::user(app);
    let user_exists = succeeds("id", &[&user]);
    ensure!(record.is_some() || user_exists, "{app} is not installed");
    remove_units(app)?;
    let _ = fs::remove_file(record_path(app));
    remove_dir(Path::new(APPS).join(app))?;
    remove_dir(Path::new(SECRETS).join(app))?;
    apply_network()?;
    let data = units::data_dir(app);
    if purge && user_exists {
        let uid = output("id", &["-u", &user])?;
        if fs::symlink_metadata(&data).is_ok_and(|m| m.is_dir() && m.uid().to_string() == uid) {
            remove_dir(&data)?;
        }
        run("userdel", &[&user])?;
        println!("Removed {app} and its data");
    } else {
        println!("Removed {app}. Its data is still in {data}; `n1 uninstall --purge {app}` deletes it");
    }
    let used: BTreeSet<String> = all_records()?.into_iter().flat_map(|r| r.packages).collect();
    let unused: Vec<String> = record.map(|r| r.packages).unwrap_or_default().into_iter().filter(|p| !used.contains(p)).collect();
    if !unused.is_empty() {
        println!("No other n1 app needs these packages; they stay installed: {}", unused.join(", "));
    }
    Ok(())
}

fn set_paused(app: &str, paused: bool) -> Result<()> {
    let mut r = require_record(app)?;
    r.paused = paused;
    activate(&r, false)?;
    println!("{app} is {}", if paused { "paused" } else { "running" });
    Ok(())
}

fn run_job(app: &str, job: &str) -> Result<()> {
    let r = require_record(app)?;
    let cfg = release_config(app, &r.active)?;
    let known = cfg.jobs.contains_key(job) || (job == SELF_CHECK && cfg.check.is_some());
    ensure!(known, "{app} has no job {job:?}; it has: {}", cfg.jobs.keys().cloned().collect::<Vec<_>>().join(", "));
    start_and_show(&units::unit(app, job, "service"))
}

fn status(app: Option<&str>) -> Result<()> {
    let records = match app {
        Some(a) => vec![require_record(a)?],
        None => all_records()?,
    };
    if records.is_empty() {
        println!("No apps installed");
    }
    for r in records {
        println!("{}  release {}{}", r.app, r.active, if r.paused { "  PAUSED" } else { "" });
        if app.is_some() {
            println!("  kept releases: {}", releases(&r.app).join(", "));
        }
        let cfg = release_config(&r.app, &r.active)?;
        for (job, j) in &cfg.jobs {
            if j.schedule.is_empty() {
                println!("  job {job}: on demand (`n1 run {job}`)");
                continue;
            }
            let svc = units::unit(&r.app, job, "service");
            let show = |unit: &str, prop: &str| output("systemctl", &["show", "-P", prop, unit]);
            let ended = show(&svc, "ExecMainExitTimestamp")?;
            let last = match (show(&svc, "ActiveState")?.as_str(), ended.as_str()) {
                ("activating", _) => "running now".to_string(),
                (_, "") => "no run since boot".to_string(),
                _ => format!("{} at {ended}", if show(&svc, "Result")? == "success" { "ok" } else { "FAILED" }),
            };
            let next = show(&units::unit(&r.app, job, "timer"), "NextElapseUSecRealtime")?;
            println!("  job {job}: last {last}; next {}", if next.is_empty() { "none" } else { &next });
        }
        for name in cfg.http.keys().chain(cfg.workers.keys()) {
            let state = output("systemctl", &["show", "-P", "ActiveState", &units::unit(&r.app, name, "service")])?;
            match r.http.get(name) {
                Some(site) => println!("  http {name}: {state}, {}", urls(site)?),
                None => println!("  worker {name}: {state}"),
            }
        }
    }
    Ok(())
}

// --- host --------------------------------------------------------------------

fn load_host() -> Result<Host> {
    match fs::read_to_string(HOST) {
        Ok(t) => Ok(serde_json::from_str(&t)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Host::default()),
        Err(e) => Err(e.into()),
    }
}

/// The Pi's own name: what .local and Tailscale know it by, and the ending of app names on Tailscale.
fn pi_name() -> Result<String> {
    let name = fs::read_to_string("/proc/sys/kernel/hostname")?.trim().to_lowercase();
    Ok(name.split('.').next().unwrap_or_default().to_string())
}

fn urls(site: &Site) -> Result<String> {
    let suffix = load_host()?.tailscale.map(|_| pi_name()).transpose()?;
    let urls: Vec<String> = proxy::names(&site.hostname, suffix.as_deref()).iter().map(|n| format!("http://{n}")).collect();
    Ok(urls.join(" or "))
}

fn unit_exists(unit: &str) -> bool {
    Path::new(UNITS).join(unit).exists()
}

/// Writes a file if it changed, and says whether it did.
fn update_file(path: &str, text: &str, mode: u32) -> Result<bool> {
    if fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    write_file(Path::new(path), text, mode)?;
    Ok(true)
}

/// Writes one of n1's own units and its configuration, and (re)starts it if either changed.
fn install_unit(unit: &str, text: &str, config_changed: bool) -> Result<()> {
    let path = Path::new(UNITS).join(unit);
    if update_file(&path.to_string_lossy(), text, 0o644)? {
        run("systemctl", &["daemon-reload"])?;
    } else if !config_changed && succeeds("systemctl", &["is-active", "--quiet", unit]) {
        return Ok(());
    }
    run("systemctl", &["enable", "--quiet", unit])?;
    run("systemctl", &["restart", unit])
}

fn apply_firewall(host: &Host) -> Result<()> {
    // Lines look like "n1-app:x:997:997::/var/lib/n1/apps/app:/usr/sbin/nologin"
    let users = fs::read_to_string("/etc/passwd")?;
    let ids: Vec<u32> = users.lines().filter(|l| l.starts_with("n1-")).filter_map(|l| l.split(':').nth(2)?.parse().ok()).collect();
    write_file(Path::new(FIREWALL), &firewall::render(&ids, host.tailscale.is_some()), 0o644)?;
    run("nft", &["-f", FIREWALL])
}

/// Brings the firewall, the proxy and the announced names in line with the installed apps.
fn apply_network() -> Result<()> {
    let host = load_host()?;
    apply_firewall(&host)?;
    if !unit_exists(PROXY_UNIT) {
        return Ok(()); // set up by an older n1; `assign_sites` refuses apps that need this
    }
    let records = all_records()?;
    let sites: Vec<&Site> = records.iter().flat_map(|r| r.http.values()).collect();
    let suffix = host.tailscale.is_some().then(pi_name).transpose()?;
    if write_proxy(&proxy::render(sites.iter().copied(), suffix.as_deref()))? {
        run("systemctl", &["reload-or-restart", PROXY_UNIT])?;
    }
    let names: String = sites.iter().map(|s| format!("{}\n", s.hostname)).collect();
    if update_file(NAMES, &names, 0o644)? {
        run("systemctl", &["restart", NAMES_UNIT])?;
    }
    Ok(())
}

/// Replaces the proxy's configuration, but only with one that nginx accepts. Says whether it changed.
fn write_proxy(text: &str) -> Result<bool> {
    let new = format!("{PROXY}.new");
    write_file(Path::new(&new), text, 0o644)?;
    make_dir("/run/n1proxy", 0o755)?; // for the pid file; systemd removes it whenever the proxy stops
    let valid = output("nginx", &["-t", "-q", "-c", &new]);
    fs::remove_file(&new)?;
    valid.context("nginx rejected the generated configuration")?;
    update_file(PROXY, text, 0o644)
}

/// Installs the proxy and the service that announces app names on the local network.
fn setup_hostnames() -> Result<()> {
    if !unit_exists(PROXY_UNIT) {
        ensure!(!port_open(80), "something else already uses port 80, which n1 needs for app hostnames; see `sudo ss -ltnp` on the Pi");
        let had_nginx = installed_package("nginx");
        install_missing(&["nginx", "avahi-daemon", "avahi-utils"])?;
        if !had_nginx {
            run("systemctl", &["disable", "--quiet", "--now", "nginx"])?; // n1 runs its own, with its own configuration
        }
    }
    // Without apps at first; `apply_network` adds them.
    let config_changed = !Path::new(PROXY).exists() && write_proxy(&proxy::render([], None))?;
    install_unit(
        PROXY_UNIT,
        &format!(
            "# Generated by n1\n[Unit]\nDescription=n1 proxy for app hostnames\nAfter=network.target\n\n\
             [Service]\nExecStart=/usr/sbin/nginx -c {PROXY}\nExecReload=/usr/sbin/nginx -c {PROXY} -s reload\n\
             RuntimeDirectory=n1proxy\nRestart=always\nRestartSec=5\n\n[Install]\nWantedBy=multi-user.target\n"
        ),
        config_changed,
    )?;
    let mut changed = update_file(NAMES_SCRIPT, include_str!("publish-names.sh"), 0o755)?;
    if !Path::new(NAMES).exists() {
        changed |= update_file(NAMES, "", 0o644)?;
    }
    install_unit(
        NAMES_UNIT,
        &format!(
            "# Generated by n1\n[Unit]\nDescription=n1 app names on the local network\nWants=avahi-daemon.service\n\
             After=avahi-daemon.service network-online.target\n\n\
             [Service]\nExecStart={NAMES_SCRIPT} {NAMES}\nUser=avahi\nRestart=always\nRestartSec=5\n\n\
             [Install]\nWantedBy=multi-user.target\n"
        ),
        changed,
    )
}

/// Safe to repeat, also to pick up a changed address or name of the Pi.
fn enable_tailscale() -> Result<()> {
    ensure!(unit_exists(PROXY_UNIT), "run `n1 host setup` again first; this feature needs app hostnames");
    if !succeeds("sh", &["-c", "command -v tailscale"]) {
        install_tailscale()?;
    }
    // Only for inbound connections: the Pi keeps its own DNS and doesn't use networks shared by other devices.
    let prefs = ["--accept-dns=false", "--accept-routes=false"];
    let status = output("tailscale", &["status", "--json"]).unwrap_or_default();
    let state = serde_json::from_str::<serde_json::Value>(&status).unwrap_or_default();
    if state["BackendState"] == "Running" {
        run("tailscale", &[&["set"], &prefs[..]].concat())?;
    } else {
        println!("Log in to Tailscale with the link below. This waits for up to 10 minutes");
        run("tailscale", &[&["up", "--timeout=10m"], &prefs[..]].concat())?;
    }
    let tailnet = Tailnet { v4: output("tailscale", &["ip", "-4"])?, v6: output("tailscale", &["ip", "-6"])? };

    install_missing(&["dnsmasq-base"])?;
    let pi = pi_name()?;
    let changed = update_file(DNS, &tailscale::dns_config(&tailnet, &pi), 0o644)?;
    install_unit(
        DNS_UNIT,
        &format!(
            "# Generated by n1\n[Unit]\nDescription=n1 app names for Tailscale devices\nAfter=network.target tailscaled.service\n\n\
             [Service]\nExecStart=/usr/sbin/dnsmasq --keep-in-foreground --conf-file={DNS} --pid-file=\nRestart=always\nRestartSec=5\n\n\
             [Install]\nWantedBy=multi-user.target\n"
        ),
        changed,
    )?;
    let host = Host { tailscale: Some(tailnet.clone()) };
    write_file(Path::new(HOST), &serde_json::to_string_pretty(&host)?, 0o644)?;
    apply_network()?;
    println!("Tailscale is on: apps are also at http://NAME.{pi} for your Tailscale devices, once their DNS is set up");
    println!("{}", tailscale::instructions(&tailnet, &pi));
    Ok(())
}

fn install_tailscale() -> Result<()> {
    println!("Installing Tailscale");
    if !installed_package("curl") {
        apt(&["update"])?;
        apt(&["install", "-y", "curl", "ca-certificates"])?;
    }
    let source = "https://pkgs.tailscale.com/stable/ubuntu/resolute"; // Ubuntu 26.04, the only one n1 supports
    for (from, to) in [
        ("noarmor.gpg", "/usr/share/keyrings/tailscale-archive-keyring.gpg"),
        ("tailscale-keyring.list", "/etc/apt/sources.list.d/tailscale.list"),
    ] {
        run("curl", &["-fsSL", "--retry", "3", "-o", to, &format!("{source}.{from}")])?;
        fs::set_permissions(to, fs::Permissions::from_mode(0o644))?;
    }
    auto_update("tailscale", "pkgs.tailscale.com")?;
    install_missing(&["tailscale"])
}

/// Exits with an error that says what is wrong, or prints the Pi's name.
fn check_tailscale() -> Result<()> {
    let tailnet = load_host()?.tailscale.context("Tailscale is not enabled")?;
    let pi = pi_name()?;
    match tailscale::check_split_dns(&output("tailscale", &["dns", "status", "--json"])?, &tailnet, &pi)? {
        Ok(()) => println!("{pi}"),
        Err(problem) => bail!("{problem}"),
    }
    Ok(())
}

fn host_setup() -> Result<()> {
    let os = fs::read_to_string("/etc/os-release")?;
    let has = |line: &str| os.lines().any(|l| l.replace('"', "") == line);
    ensure!(has("ID=ubuntu") && has("VERSION_ID=26.04"), "n1 only supports Ubuntu 26.04");
    ensure!(!succeeds("sh", &["-c", "ufw status | grep -q '^Status: active'"]), "ufw is active and would conflict with n1's firewall; run `sudo ufw disable` first");
    if !succeeds("sh", &["-c", "command -v nft"]) {
        install_missing(&["nftables"])?;
    }
    for (d, mode) in [("/etc/n1", 0o755), (RECORDS, 0o755), (SECRETS, 0o700), (APPS, 0o755), (&units::data_dir(""), 0o755)] {
        make_dir(d, mode)?;
    }
    write_file(
        &Path::new(UNITS).join(FIREWALL_UNIT),
        &format!(
            "# Generated by n1\n[Unit]\nDescription=n1 firewall (inbound only from the local network)\nDefaultDependencies=no\n\
             After=local-fs.target\nWants=network-pre.target\nBefore=network-pre.target shutdown.target\nConflicts=shutdown.target\n\n\
             [Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/usr/sbin/nft -f {FIREWALL}\n\n[Install]\nWantedBy=sysinit.target\n"
        ),
        0o644,
    )?;
    run("systemctl", &["daemon-reload"])?;
    setup_hostnames()?; // installs packages, so it must come before the 60 seconds start
    // Undone in 60 seconds unless the Mac confirms over a new connection that SSH still works.
    if !succeeds("systemctl", &["is-enabled", FIREWALL_UNIT]) {
        succeeds("systemctl", &["stop", &format!("{FIREWALL_REVERT}.timer")]);
        run("systemd-run", &["--quiet", "--collect", &format!("--unit={FIREWALL_REVERT}"), "--on-active=60",
            "sh", "-c", &format!("nft delete table inet n1; rm -f {FIREWALL}")])?;
    }
    apply_network()?;
    println!("Firewall is on: SSH and apps accept connections from private addresses only");
    println!("Apps get their own addresses, such as http://my-app.local. This Pi is {}.local", pi_name()?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_from_before_hostnames_still_load() {
        let old = r#"{"app": "a", "active": "1", "paused": true, "ports": [], "packages": ["p"]}"#;
        let r: Record = serde_json::from_str(old).unwrap();
        assert!(r.paused && r.http.is_empty());
    }

    #[test]
    fn operation_ids_cannot_escape_the_folder() {
        assert!(op_dir("20260101-1").is_ok());
        assert!(op_dir("../x").is_err());
    }
}
