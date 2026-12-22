//! The half of n1 that runs as root on the Pi.
//!
//! Operations run detached from SSH (see `start`), so a dropped connection can't interrupt them.
//! The client reads progress with `follow`, which it can call again after reconnecting.
use crate::config::{Config, Runtime, SELF_CHECK};
use crate::{firewall, units};
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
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
}

/// What n1 knows about an installed app.
#[derive(Serialize, Deserialize, Clone)]
struct Record {
    app: String,
    /// Active release: a folder name under the app's releases.
    active: String,
    paused: bool,
    ports: Vec<u16>,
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
        if !alive && !dir.join("result").exists() {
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

    let taken = all_records()?.into_iter().map(|r| (r.app, r.ports)).collect();
    firewall::check_clashes(app, &cfg.ports(), &taken)?;
    for p in cfg.ports() {
        let ours = previous.as_ref().is_some_and(|r| r.ports.contains(&p));
        ensure!(ours || !port_open(p), "port {p} is already used by something n1 doesn't manage");
    }
    install_packages(&cfg)?;
    create_user(app)?;

    let short: String = commit.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(24).collect();
    let id = format!("{}-{short}", output("date", &["-u", "+%Y%m%d%H%M%S"])?);
    println!("Building release {id}");
    let result = build(&cfg, bundle, &id).and_then(|_| {
        let paused = paused || previous.as_ref().is_some_and(|r| r.paused);
        let next = Record { app: app.into(), active: id.clone(), paused, ports: cfg.ports(), packages: cfg.packages.clone() };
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

fn remove_release(app: &str, id: &str) -> Result<()> {
    remove_dir(release_dir(app, id))?;
    let _ = fs::remove_file(secrets_file(app, id));
    Ok(())
}

fn create_user(app: &str) -> Result<()> {
    let user = units::user(app);
    let data = format!("/var/lib/{app}");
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
    write_file(
        Path::new("/etc/apt/apt.conf.d/52n1-google-chrome"),
        "// Installed by n1: include Chrome in automatic updates.\nUnattended-Upgrade::Origins-Pattern { \"site=dl.google.com\"; };\n",
        0o644,
    )
}

// --- activating releases -----------------------------------------------------

fn installed_units(app: &str) -> Result<Vec<String>> {
    let p = units::prefix(app);
    let mut v: Vec<String> = fs::read_dir(UNITS)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&p) && (n.ends_with(".service") || n.ends_with(".timer")))
        .collect();
    v.sort();
    Ok(v)
}

/// Units that start by themselves: timers, and services that aren't run by a timer.
fn startable(units: &[String]) -> Vec<&str> {
    let runs_by_itself = |u: &&String| match u.strip_suffix(".service") {
        Some(base) => !units.contains(&format!("{base}.timer")) && !base.ends_with(&format!(".{SELF_CHECK}")),
        None => true,
    };
    units.iter().filter(runs_by_itself).map(String::as_str).collect()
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
    let own = startable(&all);
    systemctl(&["stop"], &own)?;
    let deadline = Instant::now() + Duration::from_secs(900);
    let mut announced = false;
    for job in all.iter().filter(|u| u.ends_with(".service") && !own.contains(&u.as_str())) {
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
            apply_firewall()?;
            bail!("deploy failed; there was no earlier release, so nothing is active")
        }
    }
}

fn render_units(r: &Record) -> Result<BTreeMap<String, String>> {
    let (dir, secrets) = (release_dir(&r.app, &r.active), secrets_file(&r.app, &r.active));
    let cfg = release_config(&r.app, &r.active)?;
    Ok(units::render(&cfg, &dir.to_string_lossy(), &secrets.to_string_lossy()))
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
    apply_firewall()?;

    if checks && cfg.check.is_some() {
        println!("Running the app's check");
        start_and_show(&units::unit(app, SELF_CHECK, "service")).context("the app's check failed")?;
    }
    let names: Vec<String> = wanted.into_keys().collect();
    let own = startable(&names);
    if r.paused {
        return systemctl(&["disable", "--quiet"], &own);
    }
    systemctl(&["enable", "--quiet"], &own)?;
    systemctl(&["restart"], &own)?;
    if checks { health(&cfg) } else { Ok(()) }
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

fn health(cfg: &Config) -> Result<()> {
    for (name, svc) in &cfg.services {
        let unit = units::unit(&cfg.name, name, "service");
        let deadline = Instant::now() + Duration::from_secs(30);
        let healthy = || match (svc.port, &svc.health) {
            (Some(p), Some(h)) => http_status(p, h).is_ok_and(|s| s < 400),
            (Some(p), None) => port_open(p),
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
    let all = installed_units(app)?;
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
    let taken = all_records()?.into_iter().map(|r| (r.app, r.ports)).collect();
    firewall::check_clashes(app, &cfg.ports(), &taken)?;
    let next = Record { active: target, ports: cfg.ports(), packages: cfg.packages, ..current.clone() };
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
    apply_firewall()?;
    let data = format!("/var/lib/{app}");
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
        for job in cfg.jobs.keys() {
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
        for (name, s) in &cfg.services {
            let state = output("systemctl", &["show", "-P", "ActiveState", &units::unit(&r.app, name, "service")])?;
            println!("  service {name}: {state}{}", s.port.map(|p| format!(", port {p}")).unwrap_or_default());
        }
    }
    Ok(())
}

// --- host --------------------------------------------------------------------

fn apply_firewall() -> Result<()> {
    let ports = all_records()?.into_iter().flat_map(|r| r.ports).collect();
    write_file(Path::new(FIREWALL), &firewall::render(&ports), 0o644)?;
    run("nft", &["-f", FIREWALL])
}

fn host_setup() -> Result<()> {
    let os = fs::read_to_string("/etc/os-release")?;
    let has = |line: &str| os.lines().any(|l| l.replace('"', "") == line);
    ensure!(has("ID=ubuntu") && has("VERSION_ID=26.04"), "n1 only supports Ubuntu 26.04");
    ensure!(!succeeds("sh", &["-c", "ufw status | grep -q '^Status: active'"]), "ufw is active and would conflict with n1's firewall; run `sudo ufw disable` first");
    if !succeeds("sh", &["-c", "command -v nft"]) {
        apt(&["update"])?;
        apt(&["install", "-y", "nftables"])?;
    }
    for (d, mode) in [("/etc/n1", 0o755), (RECORDS, 0o755), (SECRETS, 0o700), (APPS, 0o755)] {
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
    // Undone in 60 seconds unless the Mac confirms over a new connection that SSH still works.
    if !succeeds("systemctl", &["is-enabled", FIREWALL_UNIT]) {
        succeeds("systemctl", &["stop", &format!("{FIREWALL_REVERT}.timer")]);
        run("systemd-run", &["--quiet", "--collect", &format!("--unit={FIREWALL_REVERT}"), "--on-active=60",
            "sh", "-c", &format!("nft delete table inet n1; rm -f {FIREWALL}")])?;
    }
    apply_firewall()?;
    println!("Firewall is on: SSH and app ports accept connections from private addresses only");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startable_skips_timer_driven_and_check_units() {
        let u = ["n1-a.self-check.service", "n1-a.tick.service", "n1-a.tick.timer", "n1-a.web.service"].map(String::from);
        assert_eq!(startable(&u), ["n1-a.tick.timer", "n1-a.web.service"]);
    }

    #[test]
    fn operation_ids_cannot_escape_the_folder() {
        assert!(op_dir("20260101-1").is_ok());
        assert!(op_dir("../x").is_err());
    }
}
