//! The half of n1 that runs on the Mac.
use crate::config::{Config, select_secrets, valid_name};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::fs;
use std::io::{Read, Write};
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static AGENT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/agent.bin"));
/// ssh's own exit code for connection problems.
const SSH_FAILED: i32 = 255;

const TEMPLATE: &str = r#"# How n1 runs this app on the Pi. All settings: https://github.com/capnfabs/n1#deploytoml
name = "NAME"
test = "true"                 # run on this Mac before every push
# check = "python app.py --self-check"   # run on the Pi after installing; failure rolls back
# runtime = "python"          # creates a venv from requirements.txt
# build = "make"              # shell command, run on the Pi in the new release
# packages = []               # apt packages (or google-chrome-stable)
internet = false              # may the app reach addresses outside the local network?
timezone = "Europe/Berlin"
# secrets = ["API_KEY"]       # values come from ~/.config/n1/NAME.env

[env]

# [jobs.example]
# command = "python app.py"
# schedule = ["*-*-* 07:00"]  # systemd OnCalendar

# [http.web]                     # opens at http://NAME.local
# command = "python server.py"   # must listen on $PORT, which n1 picks
# health = "/"

# [workers.queue]                # runs all the time; nothing connects to it
# command = "python worker.py"
"#;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Settings {
    host: Option<String>,
}

pub fn config_dir() -> Result<PathBuf> {
    match std::env::var_os("N1_CONFIG_DIR") {
        Some(d) => Ok(d.into()),
        None => Ok(PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".config/n1")),
    }
}

pub fn local_config() -> Result<Config> {
    Config::parse(&fs::read_to_string("deploy.toml").context("no deploy.toml here; run `n1 init` or change folder")?)
}

/// The named app, or the one in the current folder.
pub fn app_name(app: Option<String>) -> Result<String> {
    match app {
        Some(a) => {
            ensure!(valid_name(&a), "{a:?} is not a valid app name");
            Ok(a)
        }
        None => Ok(local_config()?.name),
    }
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub struct Remote {
    host: String,
    agent: String,
}

impl Remote {
    /// Order: --host / N1_HOST, ~/.config/n1/config.toml.
    pub fn connect(host: Option<String>) -> Result<Self> {
        let host = match host {
            Some(h) => h,
            None => {
                let p = config_dir()?.join("config.toml");
                let s: Settings = match fs::read_to_string(&p) {
                    Ok(t) => toml::from_str(&t).with_context(|| format!("{} is not valid", p.display()))?,
                    Err(_) => Settings::default(),
                };
                s.host.with_context(|| format!("no host set; put `host = \"user@pi\"` in {}", p.display()))?
            }
        };
        ensure!(!host.starts_with('-') && !host.is_empty(), "host {host:?} is not valid");
        ensure!(!AGENT.is_empty(), "this n1 was built without its Linux half; run `make install` in the n1 repo");
        let mut r = Remote { host, agent: String::new() };
        r.upload_agent()?;
        Ok(r)
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    fn ssh(&self, reuse: bool, tty: bool, script: &str) -> Result<Command> {
        let mut c = Command::new("ssh");
        c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3"]);
        if reuse {
            let dir = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".cache/n1");
            fs::create_dir_all(&dir)?;
            c.args(["-o", "ControlMaster=auto", "-o", "ControlPersist=30", "-o", &format!("ControlPath={}/%C", dir.display())]);
        } else {
            c.args(["-o", "ControlMaster=no", "-o", "ControlPath=none"]);
        }
        if tty {
            c.arg("-t");
        }
        // Extra options, used by the tests to reach the VM
        c.args(std::env::var("N1_SSH_ARGS").unwrap_or_default().split_whitespace());
        c.args(["--", &self.host, script]);
        Ok(c)
    }

    fn capture(&self, script: &str) -> Result<String> {
        let o = self.ssh(true, false, script)?.stdin(Stdio::null()).stderr(Stdio::inherit()).output()?;
        ensure!(o.status.success(), "command failed on {}", self.host);
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    fn send(&self, script: &str, data: &[u8]) -> Result<()> {
        let mut child = self.ssh(true, false, script)?.stdin(Stdio::piped()).spawn()?;
        let written = child.stdin.take().unwrap().write_all(data);
        ensure!(child.wait()?.success(), "upload to {} failed", self.host);
        written.context("upload failed")
    }

    /// Why only arm64: `decisions/2026-12-27-only-pi-5-on-local-network.md`.
    fn upload_agent(&mut self) -> Result<()> {
        // Identifies the build, so a new n1 replaces the copy on the Pi. Not a security check.
        let hash = AGENT.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
        let dir = "/usr/local/lib/n1";
        let path = format!("{dir}/n1-{hash:016x}");
        let probe = format!("uname -sm; sudo -n true && echo sudo; test -x {path} && echo have; true");
        let info = self.capture(&probe).with_context(|| format!("can't reach {}", self.host))?;
        ensure!(info.contains("Linux aarch64"), "{} is not 64-bit ARM Linux", self.host);
        ensure!(info.lines().any(|l| l == "sudo"), "{} needs passwordless sudo; see \"Set up a Pi\" in n1's README", self.host);
        if !info.lines().any(|l| l == "have") {
            let script = format!(
                "sudo sh -c 'set -e; mkdir -p {dir}; cat > {dir}/new.$$; chmod 755 {dir}/new.$$; mv {dir}/new.$$ {path}; \
                 find {dir} -name \"n1-*\" ! -path {path} -mmin +60 -delete'"
            );
            self.send(&script, AGENT)?;
        }
        self.agent = format!("sudo -n {path} agent");
        Ok(())
    }

    /// Runs an operation on the Pi and shows its output, reconnecting if SSH drops.
    pub fn operation(&self, args: &[&str]) -> Result<()> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let id = format!("{now}-{}", std::process::id());
        let args: Vec<String> = args.iter().map(|a| quote(a)).collect();
        self.capture(&format!("{} start {id} {}", self.agent, args.join(" ")))?;

        let mut offset = 0u64;
        let mut failures = 0;
        loop {
            let mut child = self
                .ssh(true, false, &format!("{} follow {id} {offset}", self.agent))?
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut from = child.stdout.take().unwrap();
            let mut buf = [0u8; 8192];
            loop {
                let n = from.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                failures = 0;
                offset += n as u64;
                std::io::stdout().write_all(&buf[..n])?;
                std::io::stdout().flush()?;
            }
            match child.wait()?.code() {
                Some(0) => return Ok(()),
                Some(SSH_FAILED) | None => {
                    failures += 1;
                    ensure!(failures <= 20, "lost contact with {}; the operation continues there. Check with `n1 status`", self.host);
                    eprintln!("Connection lost; the operation continues on the Pi. Reconnecting…");
                    std::thread::sleep(Duration::from_secs(3));
                }
                Some(_) => bail!("failed on {}", self.host),
            }
        }
    }

    pub fn status(&self, app: Option<&str>) -> Result<()> {
        println!("{}", self.capture(&format!("{} status {}", self.agent, app.unwrap_or_default()))?);
        Ok(())
    }

    pub fn logs(&self, app: &str, lines: u32, follow: bool) -> Result<()> {
        let f = if follow { "-f" } else { "--no-pager" };
        let script = format!("sudo -n journalctl {f} -n {lines} -u {}", quote(&format!("n1-{app}.*")));
        self.ssh(true, follow, &script)?.status()?; // Ctrl-C while following is not an error
        Ok(())
    }

    pub fn host_setup(&self) -> Result<()> {
        self.operation(&["host-setup"])?;
        let ok = self.ssh(false, false, &format!("{} confirm-firewall", self.agent))?.stdin(Stdio::null()).status()?.success();
        ensure!(ok, "can't open a new SSH connection with the firewall on; it turns itself off within 60 seconds");
        println!("{} is ready", self.host);
        Ok(())
    }

    pub fn enable_tailscale(&self) -> Result<()> {
        self.operation(&["enable-feature", "tailscale"])?;
        print!("Press Enter once the nameserver is added: ");
        std::io::stdout().flush()?;
        std::io::stdin().read_line(&mut String::new())?;
        let o = self.ssh(true, false, &format!("{} check-tailscale", self.agent))?.stdin(Stdio::null()).output()?;
        let problem = String::from_utf8_lossy(&o.stderr);
        ensure!(o.status.success(), "{}. Repeat `n1 host enable-feature tailscale` to check again", problem.trim().trim_start_matches("error: "));
        let pi = String::from_utf8_lossy(&o.stdout).trim().to_string();
        println!("The Tailscale account sends names ending in .{pi} to the Pi");
        // Any name works; this one can't be in a cache.
        let name = format!("check-{}.{pi}", std::process::id());
        match (name.as_str(), 80).to_socket_addrs() {
            Ok(_) => println!("This Mac can look them up"),
            Err(_) => println!("This Mac can't look them up yet. That's expected if it isn't connected to Tailscale"),
        }
        Ok(())
    }
}

pub struct PushOptions {
    pub dirty: bool,
    pub paused: bool,
    pub skip_tests: bool,
}

pub fn push(host: Option<String>, opt: PushOptions) -> Result<()> {
    let cfg = local_config()?;
    let changes = git(&["status", "--porcelain", "--", "."])?;
    let is_dirty = !changes.is_empty();
    ensure!(opt.dirty || !is_dirty, "there are uncommitted changes; commit them or use --dirty:\n{}", String::from_utf8_lossy(&changes).trim_end());
    let mut commit = String::from_utf8(git(&["rev-parse", "--short=10", "HEAD"])?)?.trim().to_string();
    if is_dirty {
        commit += "-dirty";
    }

    let secrets = if cfg.secrets.is_empty() {
        String::new()
    } else {
        let p = config_dir()?.join(format!("{}.env", cfg.name));
        let text = fs::read_to_string(&p).with_context(|| format!("can't read the secrets file {}", p.display()))?;
        select_secrets(&text, &cfg.secrets).with_context(|| format!("in {}", p.display()))?
    };

    if let (Some(test), false) = (&cfg.test, opt.skip_tests) {
        println!("Testing: {test}");
        ensure!(Command::new("sh").args(["-c", test]).status()?.success(), "tests failed; nothing was deployed");
    }

    let tar = if is_dirty { tar_working_folder()? } else { tar_commit(Path::new("."))? };
    let remote = Remote::connect(host)?;
    println!("Pushing {} {commit} to {}", cfg.name, remote.host());
    let dir = remote.capture("umask 077; mktemp -d /tmp/n1-bundle.XXXXXXXXXX")?;
    ensure!(dir.starts_with("/tmp/n1-bundle."), "unexpected reply from {}", remote.host());
    remote.send(&format!("cat > {dir}/app.tar"), &tar)?;
    remote.send(&format!("cat > {dir}/deploy.toml"), &fs::read("deploy.toml")?)?;
    remote.send(&format!("umask 077; cat > {dir}/secrets.env"), secrets.as_bytes())?;
    let mut args = vec!["install", &dir, "--commit", &commit];
    if opt.paused {
        args.push("--paused");
    }
    remote.operation(&args)
}

fn git(args: &[&str]) -> Result<Vec<u8>> {
    let o = Command::new("git").args(args).stderr(Stdio::inherit()).output()?;
    ensure!(o.status.success(), "`git {}` failed", args.join(" "));
    Ok(o.stdout)
}

/// The committed files of a folder, which may be a subfolder of its repo. git limits `HEAD` to the folder
/// by itself; with `HEAD:./` the archive of a subfolder is empty.
fn tar_commit(folder: &Path) -> Result<Vec<u8>> {
    git(&["-C", folder.to_str().context("bad path")?, "archive", "--format=tar", "HEAD"])
}

/// Everything except ignored files, including uncommitted ones.
fn tar_working_folder() -> Result<Vec<u8>> {
    let listed = git(&["ls-files", "-coz", "--exclude-standard"])?;
    let files: Vec<&[u8]> = listed
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty() && fs::symlink_metadata(String::from_utf8_lossy(f).as_ref()).is_ok())
        .collect();
    let list = std::env::temp_dir().join(format!("n1-files-{}", std::process::id()));
    fs::write(&list, files.join(&0u8))?;
    let o = Command::new("tar")
        .env("COPYFILE_DISABLE", "1") // no macOS metadata files
        .args(["--no-xattrs", "--null", "-cf", "-", "-T"])
        .arg(&list)
        .stderr(Stdio::inherit())
        .output();
    let _ = fs::remove_file(&list);
    let o = o?;
    ensure!(o.status.success(), "tar failed");
    Ok(o.stdout)
}

pub fn init() -> Result<()> {
    ensure!(!Path::new("deploy.toml").exists(), "deploy.toml already exists");
    let folder = std::env::current_dir()?.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let name: String = folder.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let name = if valid_name(&name) { name } else { "my-app".into() };
    fs::write("deploy.toml", TEMPLATE.replace("NAME", &name))?;
    println!("Wrote deploy.toml. Declare at least one job or service, commit it, then run `n1 push`");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote("a'b $x"), r"'a'\''b $x'");
    }

    #[test]
    fn commits_are_packed_from_the_root_or_a_subfolder() {
        let repo = tempfile::tempdir().unwrap();
        let sub = repo.path().join("apps/one");
        fs::create_dir_all(sub.join("src")).unwrap();
        for f in ["top", "apps/one/deploy.toml", "apps/one/src/main"] {
            fs::write(repo.path().join(f), f).unwrap();
        }
        let script = "git init -q && git add -A && git -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm x";
        assert!(Command::new("sh").args(["-ec", script]).current_dir(repo.path()).status().unwrap().success());
        let files = |folder: &Path| {
            let tar = repo.path().join("out.tar");
            fs::write(&tar, tar_commit(folder).unwrap()).unwrap();
            let o = Command::new("tar").arg("-tf").arg(&tar).output().unwrap();
            let names = String::from_utf8(o.stdout).unwrap();
            names.lines().filter(|l| !l.ends_with('/')).map(String::from).collect::<Vec<_>>()
        };
        assert_eq!(files(&sub), ["deploy.toml", "src/main"]);
        assert_eq!(files(repo.path()), ["apps/one/deploy.toml", "apps/one/src/main", "top"]);
    }

    #[test]
    fn template_is_valid_once_a_job_is_declared() {
        let t = TEMPLATE.replace("NAME", "x");
        assert!(Config::parse(&t).is_err());
        Config::parse(&(t + "[jobs.a]\ncommand='./a'\nschedule=['daily']")).unwrap();
    }
}
