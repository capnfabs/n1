//! End-to-end tests against a real Ubuntu 26.04 VM. Run with `make e2e`.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const HOST: &str = "lima-n1-test";

fn ssh_config() -> String {
    format!("{}/.lima/n1-test/ssh.config", std::env::var("HOME").unwrap())
}

/// Runs a script as root in the VM; returns success and combined output.
fn vm(script: &str) -> (bool, String) {
    let quoted = script.replace('\'', "'\\''");
    let o = Command::new("ssh")
        .args(["-F", &ssh_config(), "-o", "ControlPath=none", HOST, &format!("sudo bash -c '{quoted}' 2>&1")])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).trim().to_string())
}
#[track_caller]
fn vm_ok(script: &str) -> String {
    let (ok, out) = vm(script);
    assert!(ok, "in VM: {script}\n{out}");
    out
}
#[track_caller]
fn vm_fails(script: &str) {
    let (ok, out) = vm(script);
    assert!(!ok, "should fail in VM: {script}\n{out}");
}

struct App {
    dir: tempfile::TempDir,
    config: PathBuf,
}

impl App {
    fn new(toml: &str, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("n1-config");
        let app = App { config: config.clone(), dir };
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(app.repo()).unwrap();
        app.sh("git init -q && git config user.name t && git config user.email t@example.invalid && git config commit.gpgsign false");
        for (f, text) in files {
            app.write(f, text);
        }
        app.write("deploy.toml", toml);
        app.commit();
        app
    }
    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }
    fn write(&self, file: &str, text: &str) {
        fs::write(self.repo().join(file), text).unwrap();
    }
    fn sh(&self, script: &str) {
        assert!(Command::new("sh").args(["-ec", script]).current_dir(self.repo()).status().unwrap().success());
    }
    fn commit(&self) {
        self.sh("chmod +x *.sh 2>/dev/null || true; git add -A && git commit -qm change");
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_n1"));
        c.args(args)
            .current_dir(self.repo())
            .env("N1_HOST", HOST)
            .env("N1_SSH_ARGS", format!("-F {}", ssh_config()))
            .env("N1_CONFIG_DIR", &self.config)
            .stdin(Stdio::null());
        c
    }
    #[track_caller]
    fn ok(&self, args: &[&str]) -> String {
        let (ok, out) = text(self.cmd(args).output().unwrap());
        println!("$ n1 {}\n{out}", args.join(" "));
        assert!(ok, "n1 {args:?} failed:\n{out}");
        out
    }
    #[track_caller]
    fn fails(&self, args: &[&str], reason: &str) {
        let (ok, out) = text(self.cmd(args).output().unwrap());
        println!("$ n1 {}\n{out}", args.join(" "));
        assert!(!ok && out.contains(reason), "n1 {args:?} should fail with {reason:?}:\n{out}");
    }
}
fn text(o: Output) -> (bool, String) {
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}
fn units(app: &str) -> String {
    vm_ok(&format!("ls /etc/systemd/system | grep '^n1-{app}[.]' || true")).replace('\n', " ")
}
fn active(app: &str) -> String {
    vm_ok(&format!("sed -n 's/.*\"active\": \"\\(.*\\)\".*/\\1/p' /etc/n1/apps/{app}.json"))
}
#[track_caller]
fn wait_for(what: &str, seconds: u64, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn clean_slate() {
    vm_ok(
        "systemctl stop stray stray2 printer taildevice 2>/dev/null
         for f in $(ls /etc/systemd/system | grep -E '^n1(-|proxy|names|dns)'); do systemctl disable -q --now $f; rm /etc/systemd/system/$f; done; systemctl daemon-reload
         for u in $(cut -d: -f1 /etc/passwd | grep '^n1-'); do userdel $u; done
         systemctl disable -q --now n1firewall 2>/dev/null; nft delete table inet n1 2>/dev/null
         rm -rf /tmp/n1-bundle.* /etc/n1 /opt/n1 /var/lib/n1 /usr/local/lib/n1 /etc/systemd/system/n1firewall.service /usr/local/bin/tailscale /var/tmp/fake-tailscale*; true",
    );
    // So that the setup has to install and configure them
    vm_ok("DEBIAN_FRONTEND=noninteractive apt-get -qq -o DPkg::Lock::Timeout=600 purge -y nginx nginx-common avahi-daemon avahi-utils dnsmasq-base >/dev/null 2>&1; ! command -v nginx");
    vm_ok(&format!("cat > /var/tmp/ask.py <<\"END\"\n{ASK}END"));
    neighbours();
}

fn neighbours() {
    // Fake neighbours: one with a private address, one with a public one (documentation ranges),
    // and one on a fake Tailscale network.
    vm_ok(
        "for n in lan wan; do ip netns del $n 2>/dev/null; ip link del v-$n 2>/dev/null
           ip netns add $n; ip link add v-$n type veth peer name eth0 netns $n; ip link set v-$n up; ip -n $n link set eth0 up; done
         ip addr add 10.99.0.1/24 dev v-lan; ip -n lan addr add 10.99.0.2/24 dev eth0
         ip addr add 203.0.113.1/24 dev v-wan; ip -n wan addr add 203.0.113.2/24 dev eth0
         ip addr add 2001:db8::1/64 dev v-wan nodad; ip -n wan addr add 2001:db8::2/64 dev eth0 nodad
         ip -n lan route add default via 10.99.0.1
         ip addr add fd10:99::1/64 dev v-lan nodad; ip -n lan addr add fd10:99::2/64 dev eth0 nodad
         ip -n lan route add default via fd10:99::1
         for a in fd20:99::1 2001:db8:20::1; do ip addr del $a/64 dev $(ip -4 -o route get 192.0.2.1 | sed 's/.* dev \\([^ ]*\\).*/\\1/') 2>/dev/null; done
         ip netns del tail 2>/dev/null; ip link del tailscale0 2>/dev/null
         ip netns add tail; ip link add tailscale0 type veth peer name eth0 netns tail; ip link set tailscale0 up; ip -n tail link set eth0 up
         ip addr add 100.64.0.1/10 dev tailscale0; ip -n tail addr add 100.64.0.2/10 dev eth0
         ip addr add fd7a:115c:a1e0::1/48 dev tailscale0 nodad; ip -n tail addr add fd7a:115c:a1e0::2/48 dev eth0 nodad",
    );
}

const JOB: &str = "name='e2e-job'\ncheck='./check.sh'\nsecrets=['TOKEN']\nenv={GREETING='hi 100%'}\n
[jobs.tick]\ncommand='./tick.sh'\nschedule=['*-*-* 03:00']\n
[jobs.manual]\ncommand='./manual.sh'\n";
const TICK: &str = "#!/bin/sh\necho \"$GREETING token=$TOKEN tz=$TZ\" | tee -a \"$HOME/ticks\"\n";
const WEB: &str = "name='e2e-web'\n[http.web]\ncommand='/usr/bin/python3 server.py'\nhealth='/'\n";
/// Only listens on localhost, says what the proxy sent, and accepts upgrades like a WebSocket server.
const SERVER: &str = r#"
import http.server, os
class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        if self.headers.get("Upgrade"):
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.end_headers()
            self.wfile.write(b"upgraded")
            self.close_connection = True
            return
        body = f"{os.environ.get('NAME', 'hello')} at {self.headers['Host']} for {self.headers['X-Forwarded-For']}".encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
http.server.ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler).serve_forever()
"#;

/// Looks a name up at one DNS or mDNS server: ask.py SERVER PORT NAME [4|6]. Prints the IPv4 or IPv6 address.
const ASK: &str = r#"
import socket, struct, sys
server, port, name = sys.argv[1], int(sys.argv[2]), sys.argv[3]
family, kind, size = (socket.AF_INET6, 28, 16) if sys.argv[4:] == ["6"] else (socket.AF_INET, 1, 4)
question = b"".join(bytes([len(p)]) + p.encode() for p in name.split(".")) + b"\0" + struct.pack(">HH", kind, 1)
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.settimeout(2)
s.sendto(struct.pack(">6H", 7, 0x100, 1, 0, 0, 0) + question, (server, port))
reply = s.recv(4096)
answers = struct.unpack(">H", reply[6:8])[0]
if not answers: sys.exit("no answer")
print(socket.inet_ntop(family, reply[12 + len(question) + 12:][:size]))
"#;

/// Stands in for the real command, which needs an account.
const FAKE_TAILSCALE: &str = r#"#!/bin/sh
case "$1 $2" in
  "status --json") if test -e /var/tmp/fake-tailscale; then echo "{\"BackendState\":\"Running\"}"; else echo "{\"BackendState\":\"NeedsLogin\"}"; fi ;;
  "up "*) echo "$@" > /var/tmp/fake-tailscale; echo "To authenticate, visit: https://login.example/abc" >&2 ;;
  "set "*) echo "$@" >> /var/tmp/fake-tailscale ;;
  "ip -4") echo 100.64.0.1 ;;
  "ip -6") echo fd7a:115c:a1e0::1 ;;
  "dns status") cat /var/tmp/fake-tailscale-dns 2>/dev/null || echo "{}" ;;
  *) echo "unexpected: $@" >&2; exit 1 ;;
esac
"#;

/// Looks up a .local name from the local network, by multicast like any client.
fn local_address(name: &str) -> Option<String> {
    ask_local(name, 4)
}
fn local_address_v6(name: &str) -> Option<String> {
    ask_local(name, 6)
}
fn ask_local(name: &str, ip_version: u8) -> Option<String> {
    let (ok, out) = vm(&format!("ip netns exec lan python3 /var/tmp/ask.py 224.0.0.251 5353 {name}.local {ip_version}"));
    ok.then_some(out)
}
/// Opens an app by its .local name from the local network.
fn open_local(name: &str, extra: &str) -> (bool, String) {
    match local_address(name) {
        Some(a) => vm(&format!("ip netns exec lan curl -sf -m 5 {extra} --resolve {name}.local:80:{a} http://{name}.local/")),
        None => (false, format!("{name}.local has no address")),
    }
}
#[track_caller]
fn wait_for_local(name: &str, expected: &str) {
    wait_for(&format!("{name}.local to say {expected:?}"), 20, || open_local(name, "").1.contains(expected));
}

#[test]
#[ignore = "needs the VM"]
fn whole_life_of_apps() {
    let web = App::new(WEB, &[("server.py", SERVER)]);
    clean_slate();
    let job = App::new(JOB, &[("tick.sh", TICK), ("check.sh", "#!/bin/sh\necho check-ran\n"),
        ("manual.sh", "#!/bin/sh\necho manual-ran | tee -a $HOME/manual\n")]);

    // Not set up, then set up twice
    fs::write(job.config.join("e2e-job.env"), "TOKEN=s3cret\nOTHER=und3clared\n").unwrap();
    job.fails(&["push"], "n1 host setup");
    vm_fails("ls -d /tmp/n1-bundle.*"); // secrets are not left behind
    job.ok(&["host", "setup"]);
    job.ok(&["host", "setup"]);
    vm_ok("systemctl is-enabled n1firewall && ! systemctl is-active n1firewall-revert.timer");
    vm_ok("systemctl is-active n1proxy n1names avahi-daemon && ! systemctl is-enabled nginx && ! systemctl is-active nginx");

    // Independent apps, so these run at the same time
    std::thread::scope(|s| {
        s.spawn(|| job_life(&job));
        s.spawn(|| web_life(&web));
        s.spawn(tailscale_life);
    });
    // Needs a time when no names change, because that restarts all announcements; these other apps have none
    std::thread::scope(|s| {
        s.spawn(announced_ipv6_addresses);
        s.spawn(names_of_system_folders);
    });
    // These disturb the whole VM
    dropped_connections(&job);
    reboot_and_uninstall(&job, &web);
}

fn job_life(job: &App) {
    // Refusals before anything is sent
    job.write("tick.sh", &TICK.replace("tz", "zone"));
    job.fails(&["push"], "uncommitted changes");
    job.sh("git checkout -q tick.sh");
    fs::write(job.config.join("e2e-job.env"), "").unwrap();
    job.fails(&["push"], "TOKEN is missing");
    fs::write(job.config.join("e2e-job.env"), "TOKEN=s3cret\nOTHER=und3clared\n").unwrap();

    // First install, paused, then running
    assert!(job.ok(&["push", "--paused"]).contains("check-ran"));
    vm_fails("systemctl is-active n1-e2e-job.tick.timer");
    vm_fails("systemctl is-enabled n1-e2e-job.tick.timer");
    job.ok(&["push"]); // stays paused
    vm_fails("systemctl is-active n1-e2e-job.tick.timer");
    job.ok(&["resume"]);
    vm_ok("systemctl is-active n1-e2e-job.tick.timer && systemctl is-enabled n1-e2e-job.tick.timer");
    assert_eq!(units("e2e-job"), "n1-e2e-job.manual.service n1-e2e-job.self-check.service n1-e2e-job.tick.service n1-e2e-job.tick.timer");
    assert!(job.ok(&["run", "tick"]).contains("hi 100% token=s3cret tz=Europe/Berlin"));
    assert!(job.ok(&["status"]).contains("last ok at"));
    assert!(job.ok(&["logs"]).contains("token=s3cret"));
    job.fails(&["run", "nope"], "no job");
    vm_ok("! test -e /var/lib/n1/apps/e2e-job/manual"); // pushes and resume must not start on-demand jobs
    assert!(job.ok(&["run", "manual"]).contains("manual-ran"));
    vm_fails("grep -r und3clared /etc/n1"); // undeclared secrets stay on the Mac
    vm_fails("sudo -u nobody cat /etc/n1/secrets/e2e-job/*.env");
    vm_fails("sudo -u n1-e2e-job sh -c \"cat /etc/n1/secrets/e2e-job/*.env\"");
    vm_fails("sudo -u n1-e2e-job touch /opt/n1/apps/e2e-job/releases/*/x");

    // A failed check restores the previous code, settings and units
    let good = active("e2e-job");
    job.write("check.sh", "#!/bin/sh\necho broken; exit 1\n");
    job.write("deploy.toml", &JOB.replace("jobs.tick", "jobs.other").replace("hi 100%", "bye"));
    job.commit();
    job.fails(&["push"], "is active again");
    assert_eq!(active("e2e-job"), good);
    assert_eq!(units("e2e-job"), "n1-e2e-job.manual.service n1-e2e-job.self-check.service n1-e2e-job.tick.service n1-e2e-job.tick.timer");
    vm_ok("systemctl is-active n1-e2e-job.tick.timer");
    assert!(job.ok(&["run", "tick"]).contains("hi 100%"));

    // An invalid schedule is caught before the running version is touched
    job.write("check.sh", "#!/bin/sh\ntrue\n");
    job.write("deploy.toml", &JOB.replace("*-*-* 03:00", "whenever"));
    job.commit();
    let since = vm_ok("systemctl show -P ActiveEnterTimestampMonotonic n1-e2e-job.tick.timer");
    job.fails(&["push"], "systemd rejected");
    assert_eq!(vm_ok("systemctl show -P ActiveEnterTimestampMonotonic n1-e2e-job.tick.timer"), since);
    assert_eq!(active("e2e-job"), good);

    // Renaming a job removes its old units; rollback brings them back
    job.write("deploy.toml", &JOB.replace("jobs.tick", "jobs.tock").replace("03:00", "04:00"));
    job.commit();
    job.ok(&["push"]);
    assert_eq!(units("e2e-job"), "n1-e2e-job.manual.service n1-e2e-job.self-check.service n1-e2e-job.tock.service n1-e2e-job.tock.timer");
    assert!(!vm_ok("systemctl list-units --all 'n1-e2e-job.*'").contains("tick"));
    job.ok(&["rollback"]);
    assert_eq!(active("e2e-job"), good);
    assert!(units("e2e-job").contains("tick.timer"));

    // A running job is allowed to finish
    job.write("deploy.toml", JOB);
    job.write("tick.sh", "#!/bin/sh\nsleep 8\necho finished >> $HOME/slow\n");
    job.commit();
    job.ok(&["push"]);
    vm_ok("systemctl start --no-block n1-e2e-job.tick.service");
    assert!(job.ok(&["push"]).contains("Waiting for n1-e2e-job.tick.service"));
    vm_ok("grep -q finished /var/lib/n1/apps/e2e-job/slow");
    assert_eq!(vm_ok("ls /opt/n1/apps/e2e-job/releases | wc -l"), "3");
    assert_eq!(vm_ok("ls /etc/n1/secrets/e2e-job | wc -l"), "3");
}

fn web_life(web: &App) {
    // Reachable by name through the proxy, from the local network only
    let out = web.ok(&["push"]);
    assert!(out.contains("web: http://e2e-web.local"), "{out}");
    wait_for_local("e2e-web", "hello at e2e-web.local for 10.99.0.2");
    assert!(web.ok(&["status", "e2e-web"]).contains("http web: active, http://e2e-web.local"));
    let (_, out) = open_local("e2e-web", "-iN -H 'Connection: Upgrade' -H 'Upgrade: websocket'");
    assert!(out.contains("101 Switching") && out.contains("upgraded"), "{out}");
    let curl = |ns: &str, url: &str| format!("ip netns exec {ns} curl -gs -m 3 -H 'Host: e2e-web.local' {url}");
    vm_ok(&format!("{} | grep -q hello", curl("lan", "http://10.99.0.1/")));
    vm_fails(&curl("wan", "http://203.0.113.1/"));
    vm_fails(&curl("wan", "http://[2001:db8::1]/"));
    // Other names, which a foreign website could point here, get nothing
    assert_eq!(vm_ok("ip netns exec lan curl -s -o /dev/null -w '%{http_code}' -H 'Host: evil.example' http://10.99.0.1/"), "404");
    // The app's own port, or an undeclared listener, isn't reachable; SSH is, but not from outside
    let port = site_port("e2e-web", "web");
    vm_ok(&format!("curl -sf -o /dev/null localhost:{port}"));
    vm_fails(&curl("lan", &format!("http://10.99.0.1:{port}/")));
    vm_ok("systemd-run --quiet --collect --unit=stray python3 -m http.server 8999; sleep 1; curl -sf -o /dev/null localhost:8999");
    vm_fails(&curl("lan", "http://10.99.0.1:8999/"));
    vm_ok("systemctl stop stray");
    vm_ok("ip netns exec lan timeout 3 bash -c \": < /dev/tcp/10.99.0.1/22\"");
    vm_fails("ip netns exec wan timeout 3 bash -c \": < /dev/tcp/203.0.113.1/22\"");

    // Names that belong to another app or another device
    let clash = App::new(&format!("{}hostname='e2e-web'\n", WEB.replace("'e2e-web'", "'e2e-clash'")), &[("server.py", SERVER)]);
    clash.fails(&["push"], "already belongs to e2e-web");
    vm_ok("systemd-run --quiet --collect --unit=printer avahi-publish -a -R e2e-printer.local 10.99.0.2; sleep 2");
    clash.write("deploy.toml", &format!("{}hostname='e2e-printer'\n", WEB.replace("'e2e-web'", "'e2e-clash'")));
    clash.commit();
    clash.fails(&["push"], "already called e2e-printer.local (10.99.0.2)");
    vm_ok("systemctl stop printer");

    // A second service needs names; the running version isn't touched
    let good = active("e2e-web");
    let two = format!("{WEB}[http.admin]\ncommand='/usr/bin/python3 server.py'\n[workers.idle]\ncommand='/usr/bin/sleep infinity'\n");
    web.write("deploy.toml", &two);
    web.commit();
    web.fails(&["push"], "To keep web at its current address, add `hostname = \"e2e-web\"` under [http.web]");
    assert_eq!(active("e2e-web"), good);
    let named = two.replace("[http.web]", "[http.web]\nhostname='e2e-web'").replace("[http.admin]", "[http.admin]\nhostname='e2e-admin'");
    web.write("deploy.toml", &named);
    web.commit();
    web.ok(&["push"]);
    wait_for_local("e2e-admin", "hello at e2e-admin.local");
    wait_for_local("e2e-web", "hello at e2e-web.local");
    assert_eq!(site_port("e2e-web", "web"), port);
    assert!(web.ok(&["status", "e2e-web"]).contains("worker idle: active"));

    // Going back also restores the names: by hand, and after a failed push
    web.ok(&["rollback"]);
    wait_for("e2e-admin.local to disappear", 20, || local_address("e2e-admin").is_none() && local_address_v6("e2e-admin").is_none());
    wait_for_local("e2e-web", "hello");
    web.write("deploy.toml", "name='e2e-web'\n[http.web]\nhostname='e2e-other'\ncommand='/usr/bin/python3 -m http.server 8101'\n");
    web.commit();
    web.fails(&["push"], "is active again"); // binds a port that isn't $PORT
    wait_for_local("e2e-web", "hello");
    assert!(!vm_ok("cat /etc/n1/names /etc/n1/nginx.conf").contains("e2e-other"));
}

/// The Pi's private IPv6 address if it has one, or its link-local one; never a public one or Tailscale's.
fn announced_ipv6_addresses() {
    let v4 = local_address("e2e-web").expect("e2e-web.local has no IPv4 address");
    let expect_v6 = |address: &str| {
        wait_for(&format!("e2e-web.local to be at {address}"), 20, || {
            assert_eq!(local_address("e2e-web").as_ref(), Some(&v4)); // not interrupted by changes to IPv6
            local_address_v6("e2e-web").as_deref() == Some(address)
        });
    };
    let interface = vm_ok("ip -4 -o route get 192.0.2.1 | sed 's/.* dev \\([^ ]*\\).*/\\1/'");
    let link_local = vm_ok(&format!("ip -6 -o addr show dev {interface} scope link | sed 's/.* inet6 \\([^/]*\\).*/\\1/'"));
    assert!(link_local.starts_with("fe80:"), "{link_local}");
    expect_v6(&link_local);
    vm_ok(&format!("for a in fd20:99::1 2001:db8:20::1; do ip addr add $a/64 dev {interface} nodad; done"));
    expect_v6("fd20:99::1");
    vm_ok("ip netns exec lan curl -gsf -m 5 --resolve 'e2e-web.local:80:[fd20:99::1]' http://e2e-web.local/ | grep -q 'for fd10:99::2'");
    vm_ok(&format!("ip addr del fd20:99::1/64 dev {interface}"));
    expect_v6(&link_local);
    vm_ok(&format!("ip addr del 2001:db8:20::1/64 dev {interface}"));
}

fn site_port(app: &str, service: &str) -> String {
    vm_ok(&format!("python3 -c 'import json; print(json.load(open(\"/etc/n1/apps/{app}.json\"))[\"http\"][\"{service}\"][\"port\"])'"))
}

/// The real Tailscale needs an account, so this uses a fake command and a fake network interface.
fn tailscale_life() {
    // Tries to reach a Tailscale device over IPv4 and IPv6
    let out = "#!/bin/sh\nfor a in 100.64.0.2 '[fd7a:115c:a1e0::2]'; do curl -gsf -m 3 -o /dev/null http://$a:8000/ && echo \"reached $a\" || echo \"blocked $a\"; done\n";
    let both_blocked = |text: &str| text.contains("blocked 100.64.0.2") && text.contains("blocked [fd7a:115c:a1e0::2]") && !text.contains("reached");
    vm_ok("systemd-run --quiet --collect --unit=taildevice ip netns exec tail python3 -m http.server 8000 --bind ::");
    // Works for others
    wait_for("the Tailscale device", 10, || {
        vm("curl -sf -m 3 -o /dev/null http://100.64.0.2:8000/ && curl -gsf -m 3 -o /dev/null 'http://[fd7a:115c:a1e0::2]:8000/'").0
    });
    let toml = "name='e2e-tail'\ninternet=true\nbuild='./out.sh'\n[http.web]\ncommand='/usr/bin/python3 server.py'\n[jobs.out]\ncommand='./out.sh'\n";
    let app = App::new(toml, &[("server.py", SERVER), ("out.sh", out)]);
    let first = app.ok(&["push"]);
    assert!(both_blocked(&first), "the first build: {first}");

    // Before the feature is on, nothing comes in that way, whatever the address family
    let tail = |url: &str| format!("ip netns exec tail curl -gsf -m 3 {url}");
    vm_fails(&tail("-H 'Host: e2e-tail.local' http://100.64.0.1/"));
    vm_fails(&tail("-H 'Host: e2e-tail.local' 'http://[fd7a:115c:a1e0::1]/'"));

    // Turning it on: log in, then report that the account's setting is missing, then find it
    vm_ok(&format!("cat > /usr/local/bin/tailscale <<\"END\"\n{FAKE_TAILSCALE}END\nchmod 755 /usr/local/bin/tailscale"));
    let pi = vm_ok("hostname");
    let enable = ["host", "enable-feature", "tailscale"];
    let (ok, text) = text(app.cmd(&enable).output().unwrap());
    println!("{text}");
    assert!(!ok && text.contains(&format!("no nameserver for {pi} yet")), "{text}");
    assert!(text.contains("https://login.example/abc") && text.contains("Nameserver:           100.64.0.1"), "{text}");
    vm_ok(&format!("echo '{{\"SplitDNSRoutes\":{{\"{pi}.\":[{{\"Addr\":\"100.64.0.1\"}}]}}}}' > /var/tmp/fake-tailscale-dns"));
    assert!(app.ok(&enable).contains(&format!("names ending in .{pi} to the Pi")));
    vm_ok("grep -q '^up .*--accept-dns=false --accept-routes=false' /var/tmp/fake-tailscale && grep -q '^set ' /var/tmp/fake-tailscale");

    // Names and apps are reachable; other ports and other people's names aren't
    tailscale_answers(&pi);
    assert!(app.ok(&["status", "e2e-tail"]).contains(&format!("http://e2e-tail.local or http://e2e-tail.{pi}")));
    vm_ok(&format!("{} | grep -q hello", tail(&format!("-H 'Host: e2e-tail.{pi}' 'http://[fd7a:115c:a1e0::1]/'"))));
    vm_fails("ip netns exec tail python3 /var/tmp/ask.py 100.64.0.1 53 example.com");
    vm_fails(&format!("ip netns exec lan python3 /var/tmp/ask.py 10.99.0.1 53 e2e-tail.{pi}"));
    vm_ok("ip netns exec tail timeout 3 bash -c \": < /dev/tcp/100.64.0.1/22\"");
    vm_ok("systemd-run --quiet --collect --unit=stray2 python3 -m http.server 8998 --bind ::; sleep 1; curl -gsf -o /dev/null 'http://[fd7a:115c:a1e0::1]:8998/'");
    vm_fails(&tail("http://100.64.0.1:8998/"));
    vm_fails(&tail("'http://[fd7a:115c:a1e0::1]:8998/'"));
    vm_ok("systemctl stop stray2");

    // Apps still can't connect out, with or without the internet
    let job = app.ok(&["run", "out"]);
    assert!(both_blocked(&job), "internet=true: {job}");
    app.write("deploy.toml", &toml.replace("internet=true\nbuild='./out.sh'\n", ""));
    app.commit();
    app.ok(&["push"]);
    let job = app.ok(&["run", "out"]);
    assert!(both_blocked(&job), "internet=false: {job}");
    vm_ok("systemctl stop taildevice");
}

#[track_caller]
fn tailscale_answers(pi: &str) {
    let name = format!("e2e-tail.{pi}");
    wait_for("DNS over Tailscale", 20, || vm(&format!("ip netns exec tail python3 /var/tmp/ask.py 100.64.0.1 53 {name}")).1 == "100.64.0.1");
    vm_ok(&format!("ip netns exec tail curl -sf -m 5 --resolve {name}:80:100.64.0.1 http://{name}/ | grep -q 'hello at {name}'"));
}

/// Apps may be called like n1 itself, or like something else that has a folder in /var/lib.
fn names_of_system_folders() {
    let before = vm_ok("stat -c '%U %a' /var/lib/dpkg /var/lib/n1 /var/lib/n1/ops; ls /var/lib/dpkg");
    for name in ["n1", "dpkg"] {
        let toml = format!("name='{name}'\n[jobs.save]\ncommand='./save.sh'\n");
        let app = App::new(&toml, &[("save.sh", "#!/bin/sh\necho saved | tee $HOME/file\n")]);
        app.ok(&["push"]);
        assert!(app.ok(&["run", "save"]).contains("saved"));
        vm_ok(&format!("test -s /var/lib/n1/apps/{name}/file"));
        app.ok(&["uninstall", "--purge", "--yes"]);
        vm_ok(&format!("! test -e /var/lib/n1/apps/{name}"));
    }
    assert_eq!(vm_ok("stat -c '%U %a' /var/lib/dpkg /var/lib/n1 /var/lib/n1/ops; ls /var/lib/dpkg"), before);
}

fn dropped_connections(job: &App) {
    // SSH drops mid-deploy: reconnect, and separately, the Mac goes away for good
    job.write("deploy.toml", &format!("build='sleep 8'\n{JOB}"));
    job.commit();
    let push = job.cmd(&["push"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(5));
    vm("pkill -f sshd-session"); // cuts this connection too
    let (ok, out) = text(push.wait_with_output().unwrap());
    println!("{out}");
    assert!(ok && out.contains("Reconnecting"), "{out}");

    let before = active("e2e-job");
    let mut push = job.cmd(&["push"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(5));
    push.kill().unwrap();
    push.wait().unwrap();
    vm("pkill -f sshd-session");
    wait_for("the detached deploy", 60, || active("e2e-job") != before && vm("systemctl is-active n1-e2e-job.tick.timer").0);
}

fn reboot_and_uninstall(job: &App, web: &App) {
    // Survives a reboot
    vm("systemctl reboot");
    std::thread::sleep(Duration::from_secs(10));
    wait_for("the VM to come back", 120, || vm("true").0);
    neighbours();
    wait_for_local("e2e-web", "hello at e2e-web.local");
    tailscale_answers(&vm_ok("hostname"));
    vm_ok("nft list table inet n1 | grep -q 'policy drop' && systemctl is-active n1-e2e-job.tick.timer");

    assert_eq!(vm_ok("wc -l < /var/lib/n1/apps/e2e-job/manual"), "1"); // still only the explicit run

    // Uninstall keeps data and leaves the other app alone; purge deletes it
    web.ok(&["uninstall"]);
    assert_eq!(units("e2e-web"), "");
    wait_for("e2e-web.local to disappear", 20, || local_address("e2e-web").is_none());
    vm_fails("grep e2e-web /etc/n1/nginx.conf /etc/n1/names");
    job.ok(&["uninstall"]);
    assert_eq!(units("e2e-job"), "");
    vm_ok("test -s /var/lib/n1/apps/e2e-job/ticks && ! test -e /opt/n1/apps/e2e-job && ! test -e /etc/n1/secrets/e2e-job");
    job.ok(&["push"]); // reinstall finds its data
    vm_ok("test -s /var/lib/n1/apps/e2e-job/ticks && systemctl is-active n1-e2e-job.tick.timer");
    job.ok(&["uninstall", "--purge", "--yes"]);
    vm_ok("! test -e /var/lib/n1/apps/e2e-job && ! id n1-e2e-job");
    web.ok(&["uninstall", "--purge", "--yes"]);
    web.ok(&["uninstall", "e2e-tail", "--purge", "--yes"]);
    assert_eq!(vm_ok("ls /opt/n1/apps /etc/n1/apps /etc/n1/secrets | grep e2e || true"), "");
}
