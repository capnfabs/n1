#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod agent;
#[cfg_attr(target_os = "linux", allow(dead_code))]
mod client;
mod config;
mod firewall;
mod proxy;
mod tailscale;
mod units;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use client::{PushOptions, Remote, app_name};
use std::io::Write;

/// Deploy small apps to a Raspberry Pi on the local network
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// SSH destination, e.g. me@pi (default: `host` in ~/.config/n1/config.toml)
    #[arg(long, global = true, env = "N1_HOST")]
    host: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write a starter deploy.toml
    Init,
    /// Test, ship, install and check the app in this folder
    Push {
        /// Ship uncommitted changes too
        #[arg(long)]
        dirty: bool,
        /// Install without starting schedules or services
        #[arg(long)]
        paused: bool,
        #[arg(long)]
        skip_tests: bool,
    },
    /// Go back to the previous release, including its settings and secrets
    Rollback {
        app: Option<String>,
        /// A release listed by `n1 status APP`
        #[arg(long)]
        to: Option<String>,
    },
    /// Remove an app; its data is kept unless --purge is given
    Uninstall {
        app: Option<String>,
        /// Also delete the app's data and user
        #[arg(long)]
        purge: bool,
        /// Don't ask for confirmation
        #[arg(long)]
        yes: bool,
    },
    /// Show installed apps, or details of one
    Status { app: Option<String> },
    /// Show an app's logs
    Logs {
        app: Option<String>,
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: u32,
        #[arg(short, long)]
        follow: bool,
    },
    /// Run a job now
    Run { job: String, #[arg(long)] app: Option<String> },
    /// Stop an app's schedules and services until `resume`
    Pause { app: Option<String> },
    /// Start a paused app
    Resume { app: Option<String> },
    /// Manage the Pi itself
    #[command(subcommand)]
    Host(HostCmd),
    #[command(hide = true, subcommand)]
    Agent(agent::AgentCmd),
}

#[derive(Subcommand)]
enum HostCmd {
    /// Prepare a Pi: check it, turn on the firewall and set up hostnames for apps. Safe to repeat
    Setup,
    /// Turn on an optional feature. Safe to repeat
    EnableFeature { feature: agent::Feature },
}

fn confirm(question: &str, expected: &str) -> Result<()> {
    print!("{question} Type {expected} to confirm: ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim() != expected {
        bail!("cancelled");
    }
    Ok(())
}

fn dispatch(cli: Cli) -> Result<i32> {
    let host = cli.host;
    let simple = |verb: &str, app: Option<String>| Remote::connect(host.clone())?.operation(&[verb, &app_name(app)?]);
    match cli.cmd {
        Cmd::Agent(cmd) => return agent::main(cmd),
        Cmd::Init => client::init()?,
        Cmd::Push { dirty, paused, skip_tests } => client::push(host, PushOptions { dirty, paused, skip_tests })?,
        Cmd::Rollback { app, to } => {
            let app = app_name(app)?;
            let mut args = vec!["rollback", &app];
            if let Some(t) = &to {
                args.extend(["--to", t]);
            }
            Remote::connect(host)?.operation(&args)?
        }
        Cmd::Uninstall { app, purge, yes } => {
            let app = app_name(app)?;
            if purge && !yes {
                confirm(&format!("This deletes {app} and all its data."), &app)?;
            }
            let mut args = vec!["uninstall", &app];
            if purge {
                args.push("--purge");
            }
            Remote::connect(host)?.operation(&args)?
        }
        Cmd::Status { app } => {
            if let Some(a) = &app {
                app_name(Some(a.clone()))?;
            }
            Remote::connect(host)?.status(app.as_deref())?
        }
        Cmd::Logs { app, lines, follow } => Remote::connect(host)?.logs(&app_name(app)?, lines, follow)?,
        Cmd::Run { job, app } => Remote::connect(host)?.operation(&["run", &app_name(app)?, &job])?,
        Cmd::Pause { app } => simple("pause", app)?,
        Cmd::Resume { app } => simple("resume", app)?,
        Cmd::Host(HostCmd::Setup) => Remote::connect(host)?.host_setup()?,
        Cmd::Host(HostCmd::EnableFeature { feature: agent::Feature::Tailscale }) => Remote::connect(host)?.enable_tailscale()?,
    }
    Ok(0)
}

fn main() {
    let code = dispatch(Cli::parse()).unwrap_or_else(|e| {
        eprintln!("error: {e:#}");
        1
    });
    std::process::exit(code);
}
