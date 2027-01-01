//! Three agents as separate programs, with a real Mumble server: chat stays the
//! same on all of them whoever hosts and whoever is away, and hosting passes on
//! when the host quits, vanishes or freezes (spec 04, CHT-20).
//!
//! Set MUMBLE_SERVER to the server program to run it. It takes a few minutes.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

const GENERAL: &str = "c:67656e6572616c000000000000000000";
/// HST-10: voice is back within this long.
const FAILOVER: Duration = Duration::from_secs(30);

struct Pc {
    name: &'static str,
    dir: PathBuf,
    server: PathBuf,
    process: Option<(Child, ChildStdin, mpsc::UnboundedReceiver<Value>)>,
    /// The newest news of the group, and of "general".
    group: Value,
    general: Vec<String>,
    voice: bool,
    invite: String,
    pending: Vec<String>,
    id: String,
}

impl Pc {
    fn new(root: &Path, name: &'static str, server: &Path) -> Self {
        let mut pc = Self {
            name,
            dir: root.join(name),
            server: server.to_owned(),
            process: None,
            group: Value::Null,
            general: Vec::new(),
            voice: false,
            invite: String::new(),
            pending: Vec::new(),
            id: String::new(),
        };
        pc.run();
        pc
    }

    fn run(&mut self) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mumo-agent"))
            .arg("--data")
            .arg(&self.dir)
            .arg("--server")
            .arg(&self.server)
            .args(["--local-only", "--no-lookup", "--speed-test", ""])
            .args(["--advertise", "127.0.0.1:0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let (sender, events) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let _ = sender.send(serde_json::from_str(&line).unwrap());
            }
        });
        self.process = Some((child, stdin, events));
        self.group = Value::Null;
        self.general.clear();
        self.voice = false;
    }

    async fn send(&mut self, command: Value) {
        let (_, stdin, _) = self.process.as_mut().expect("it is not running");
        let mut line = command.to_string().into_bytes();
        line.push(b'\n');
        stdin.write_all(&line).await.unwrap();
    }

    /// Take in whatever it has said.
    fn hear(&mut self) {
        let Some((_, _, events)) = &mut self.process else {
            return;
        };
        while let Ok(event) = events.try_recv() {
            match event["event"].as_str().unwrap_or_default() {
                "group" => self.group = event,
                "voice" => self.voice = true,
                "offline" => {
                    self.voice = false;
                    // The group event still names the last host.
                    if !self.group.is_null() {
                        self.group["host"] = json!("");
                    }
                }
                "messages" if event["conversation"] == GENERAL => {
                    self.general = event["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| m["text"].as_str().unwrap().to_owned())
                        .collect();
                }
                "invite" => self.invite = event["link"].as_str().unwrap().to_owned(),
                "pending" => {
                    self.pending = event["people"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| p["device"].as_str().unwrap().to_owned())
                        .collect();
                }
                "error" => eprintln!("{}: {}", self.name, event["message"]),
                _ => {}
            }
        }
    }

    async fn until(&mut self, what: &str, within: Duration, done: impl Fn(&Self) -> bool) {
        let wait = async {
            loop {
                self.hear();
                if done(self) {
                    return;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        if timeout(within, wait).await.is_err() {
            panic!(
                "{}: timed out waiting for {what}; {} {:?}",
                self.name, self.group, self.general
            );
        }
    }

    async fn say(&mut self, text: &str) {
        self.send(json!({"cmd": "say", "conversation": GENERAL, "text": text}))
            .await;
    }

    /// Wait until "general" holds exactly these, each once.
    async fn reads(&mut self, wanted: &[&str]) {
        let mut wanted: Vec<String> = wanted.iter().map(|t| (*t).to_owned()).collect();
        wanted.sort();
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            self.send(json!({"cmd": "messages", "conversation": GENERAL}))
                .await;
            sleep(Duration::from_millis(200)).await;
            self.hear();
            let mut got = self.general.clone();
            got.sort();
            if got == wanted {
                return;
            }
            assert!(
                Instant::now() < end,
                "{} reads {got:?}, not {wanted:?}",
                self.name
            );
        }
    }

    fn members(&self) -> usize {
        self.group["members"].as_array().map_or(0, Vec::len)
    }

    fn hosting(&self) -> bool {
        self.group["hosting"] == true
    }

    /// Whose PC it says is hosting.
    fn host(&self) -> &str {
        self.group["host"].as_str().unwrap_or_default()
    }

    /// Stop it as the person would.
    async fn quit(&mut self) {
        self.send(json!({"cmd": "quit"})).await;
        let (mut child, _, _) = self.process.take().unwrap();
        timeout(Duration::from_secs(10), child.wait())
            .await
            .expect("it did not quit")
            .unwrap();
    }

    /// The power goes: the agent and its voice server stop without a word.
    async fn vanish(&mut self) {
        let (mut child, _, _) = self.process.take().unwrap();
        child.kill().await.unwrap();
        let _ = std::process::Command::new("pkill")
            .args(["-9", "-f"])
            .arg(self.dir.join("groups"))
            .status();
    }

    fn signal(&self, signal: &str) {
        let (child, _, _) = self.process.as_ref().unwrap();
        let status = std::process::Command::new("kill")
            .arg(signal)
            .arg(child.id().unwrap().to_string())
            .status()
            .unwrap();
        assert!(status.success());
    }

    async fn start_again(&mut self, group: &str) {
        self.run();
        self.send(json!({"cmd": "open", "group": group})).await;
    }
}

/// Wait until one of these PCs hosts and the rest are with it, and say which.
async fn settled(pcs: &mut [&mut Pc], within: Duration) -> usize {
    let start = Instant::now();
    loop {
        for pc in pcs.iter_mut() {
            pc.hear();
        }
        let hosts: Vec<usize> = (0..pcs.len()).filter(|i| pcs[*i].hosting()).collect();
        if let [host] = hosts[..] {
            let id = pcs[host].id.clone();
            if pcs.iter().all(|p| p.host() == id && p.voice) {
                eprintln!(
                    "{} hosts after {:.1} s",
                    pcs[host].name,
                    start.elapsed().as_secs_f32()
                );
                return host;
            }
        }
        assert!(
            start.elapsed() < within,
            "no single host: {:?}",
            pcs.iter()
                .map(|p| (p.name, p.hosting(), p.host().get(..6), p.voice))
                .collect::<Vec<_>>()
        );
        sleep(Duration::from_millis(100)).await;
    }
}

/// Invite `newcomer` from `admin` and let them in.
async fn join(admin: &mut Pc, newcomer: &mut Pc) {
    admin.invite.clear();
    admin.send(json!({"cmd": "invite"})).await;
    admin
        .until("an invite", FAILOVER, |p| !p.invite.is_empty())
        .await;
    let link = admin.invite.clone();
    newcomer
        .send(json!({"cmd": "join", "link": link, "my_name": newcomer.name}))
        .await;
    admin
        .until("the request", FAILOVER, |p| !p.pending.is_empty())
        .await;
    let device = admin.pending.remove(0);
    admin.pending.clear();
    admin
        .send(json!({"cmd": "approve", "device": device}))
        .await;
    newcomer
        .until("to be in", FAILOVER, |p| p.members() > 1 && p.voice)
        .await;
    newcomer.id = newcomer.group["me"].as_str().unwrap().to_owned();
}

#[tokio::test(flavor = "multi_thread")]
async fn hst_cht20_three_pcs_stay_in_step_while_the_host_moves() {
    let Some(server) = std::env::var_os("MUMBLE_SERVER").map(PathBuf::from) else {
        eprintln!("skipped: MUMBLE_SERVER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("mumo-failover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut ann = Pc::new(&root, "Ann", &server);
    let mut bob = Pc::new(&root, "Bob", &server);
    let mut cal = Pc::new(&root, "Cal", &server);

    ann.send(json!({"cmd": "create_group", "group_name": "Three", "my_name": "Ann"}))
        .await;
    ann.until("the group", FAILOVER, |p| p.hosting() && p.voice)
        .await;
    ann.id = ann.group["me"].as_str().unwrap().to_owned();
    let group = ann.group["group"].as_str().unwrap().to_owned();
    join(&mut ann, &mut bob).await;
    join(&mut ann, &mut cal).await;

    // Everyone says something.
    let mut said = vec!["a1", "b1", "c1"];
    ann.say("a1").await;
    bob.say("b1").await;
    cal.say("c1").await;
    for pc in [&mut ann, &mut bob, &mut cal] {
        pc.reads(&said).await;
    }

    // A member goes, and comes back to what was said meanwhile.
    bob.quit().await;
    ann.say("a2").await;
    cal.say("c2").await;
    said.extend(["a2", "c2"]);
    cal.reads(&said).await;
    bob.start_again(&group).await;
    bob.reads(&said).await;
    // Give the host time to tell them who is next.
    sleep(Duration::from_secs(5)).await;

    // HST-7: the host's PC vanishes. One of the others takes over.
    eprintln!("the host vanishes");
    ann.vanish().await;
    let first = settled(&mut [&mut bob, &mut cal], FAILOVER).await;
    bob.say("b3").await;
    cal.say("c3").await;
    said.extend(["b3", "c3"]);
    bob.reads(&said).await;
    cal.reads(&said).await;

    // HST-5: the creator comes back as a member, and gets what was missed.
    eprintln!("the creator returns");
    ann.start_again(&group).await;
    let host = settled(&mut [&mut bob, &mut cal, &mut ann], FAILOVER).await;
    assert_eq!(host, first, "a working host was replaced");
    ann.reads(&said).await;
    sleep(Duration::from_secs(5)).await;

    let mut pcs = [ann, bob, cal];
    // The host is Bob or Cal: put it first.
    pcs.swap(0, first + 1);
    let [mut host, mut b, mut c] = pcs;

    // HST-7: a host that quits says who is next, and it starts at once.
    eprintln!("{} quits", host.name);
    host.quit().await;
    let next = settled(&mut [&mut b, &mut c], Duration::from_secs(15)).await;
    b.say("b4").await;
    said.push("b4");
    b.reads(&said).await;
    c.reads(&said).await;
    host.start_again(&group).await;
    let now = settled(&mut [&mut b, &mut c, &mut host], FAILOVER).await;
    assert_eq!(now, next);
    host.reads(&said).await;
    sleep(Duration::from_secs(5)).await;

    let mut pcs = [b, c, host];
    pcs.swap(0, next);
    let [mut frozen, mut b, mut c] = pcs;

    // HST-8 and HST-9: the host freezes, as good as cut off. Another takes
    // over; when it wakes there are two, and it gives way.
    eprintln!("{} freezes", frozen.name);
    frozen.signal("-STOP");
    let next = settled(&mut [&mut b, &mut c], FAILOVER).await;
    b.say("b5").await;
    c.say("c5").await;
    said.extend(["b5", "c5"]);
    b.reads(&said).await;
    frozen.signal("-CONT");
    frozen.say("f5").await;
    said.push("f5");
    let now = settled(&mut [&mut b, &mut c, &mut frozen], Duration::from_secs(60)).await;
    assert_eq!(now, next, "the host with more members gave way");
    for pc in [&mut b, &mut c, &mut frozen] {
        pc.reads(&said).await;
    }

    // Everyone leaves. One comes back alone, hosts, and is joined by the rest.
    eprintln!("everyone leaves");
    for pc in [&mut b, &mut c, &mut frozen] {
        pc.quit().await;
    }
    c.start_again(&group).await;
    c.until("to host alone", Duration::from_secs(60), |p| {
        p.hosting() && p.voice
    })
    .await;
    c.say("alone").await;
    said.push("alone");
    b.start_again(&group).await;
    frozen.start_again(&group).await;
    for pc in [&mut c, &mut b, &mut frozen] {
        pc.reads(&said).await;
    }
    for pc in [&mut c, &mut b, &mut frozen] {
        pc.quit().await;
    }
    let _ = std::fs::remove_dir_all(&root);
}
