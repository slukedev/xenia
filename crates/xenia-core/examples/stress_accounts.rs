#![recursion_limit = "256"]
//! Many accounts at once, headless, with timings: the core's side of "fast with a bunch of
//! accounts". Signs in to the stress accounts (scripts/dev/seed-stress.mjs and
//! seed-stress-xmpp.mjs) one after another as a person would, then measures what the app would
//! feel: time to each first list, time until every list settles, list rebuilds while idle, CPU
//! and threads, filter and search across every account, and paging a 20,000 message room.
//!
//!   cargo run -p xenia-core --example stress_accounts --profile dev -- --dir /Volumes/slukedev/xenia-scratch-scale/core
//!
//! Run it again with the same `--dir` for a cold start of the same accounts (no sign-ins): the
//! secrets are kept in `<dir>/secrets.json`, which is for the local test servers only.
//! `--matrix 12 --xmpp 6 --idle 60` are the defaults.

use std::{
    collections::HashMap,
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use xenia_core::*;

const PASSWORD: &str = "relay-dev-password";

/// Secrets in a file, so a second run starts the same accounts cold. Test servers only.
struct FileSecrets {
    path: PathBuf,
    map: Mutex<HashMap<String, String>>,
}

impl FileSecrets {
    fn open(path: PathBuf) -> Self {
        let map = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Self { path, map: Mutex::new(map) }
    }
    fn write(&self, map: &HashMap<String, String>) {
        let _ = std::fs::write(&self.path, serde_json::to_string(map).unwrap());
    }
}

impl SecretStore for FileSecrets {
    fn load(&self, key: String) -> Option<String> {
        self.map.lock().unwrap().get(&key).cloned()
    }
    fn save(&self, key: String, value: String) -> bool {
        let mut map = self.map.lock().unwrap();
        map.insert(key, value);
        self.write(&map);
        true
    }
    fn delete(&self, key: String) {
        let mut map = self.map.lock().unwrap();
        map.remove(&key);
        self.write(&map);
    }
}

/// Counts and keeps what the app would be told.
#[derive(Default)]
struct Probe {
    accounts: Mutex<Vec<AccountInfo>>,
    list: Mutex<Option<ListState>>,
    list_calls: AtomicUsize,
    /// Summaries that crossed to the app: changed ones only.
    list_rows_sent: AtomicU64,
    mirror: Mutex<ListMirror>,
    connected_at: Mutex<HashMap<String, f64>>,
    t0: Mutex<Option<Instant>>,
    account_calls: AtomicUsize,
    incoming: AtomicUsize,
    first_list: Mutex<Option<Instant>>,
}

impl MessengerListener for Probe {
    fn on_accounts_changed(&self, accounts: Vec<AccountInfo>) {
        self.account_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(t0) = *self.t0.lock().unwrap() {
            let mut connected = self.connected_at.lock().unwrap();
            for a in &accounts {
                if matches!(a.connection, ConnectionState::Connected) {
                    connected.entry(a.title.clone()).or_insert_with(|| t0.elapsed().as_secs_f64());
                }
            }
        }
        *self.accounts.lock().unwrap() = accounts;
    }
    fn on_lists_changed(&self, change: ListChange) {
        self.list_calls.fetch_add(1, Ordering::Relaxed);
        self.list_rows_sent.fetch_add(change.summaries.len() as u64, Ordering::Relaxed);
        let state = self.mirror.lock().unwrap().apply(change);
        if state.is_loaded {
            self.first_list.lock().unwrap().get_or_insert_with(Instant::now);
        }
        *self.list.lock().unwrap() = Some(state);
    }
    fn on_incoming_message(&self, _: IncomingMessage) {
        self.incoming.fetch_add(1, Ordering::Relaxed);
    }
    fn on_encryption_changed(&self, _: AccountId, _: EncryptionStatus) {}
    fn on_verification_request(&self, _: AccountId, _: VerificationPeer) {}
}

impl Probe {
    fn rows(&self) -> usize {
        self.list.lock().unwrap().as_ref().map_or(0, |s| s.together.rows.len() + s.together.pins.len())
    }
}

/// Thread count, resident memory (KB) and CPU seconds of this process, from `ps`.
fn process() -> (usize, u64, f64) {
    let pid = std::process::id().to_string();
    let threads = Command::new("ps")
        .args(["-M", "-p", &pid])
        .output()
        .map_or(0, |o| o.stdout.split(|b| *b == b'\n').count().saturating_sub(2));
    let out = Command::new("ps")
        .args(["-o", "rss=,time=", "-p", &pid])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut parts = out.split_whitespace();
    let rss = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let cpu = parts.next().map_or(0.0, |t| {
        // [[hh:]mm:]ss.cc
        t.split(':').fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0))
    });
    (threads, rss, cpu)
}

/// The most threads seen, sampled every half second.
static THREAD_PEAK: AtomicUsize = AtomicUsize::new(0);

fn sample_threads() {
    std::thread::spawn(|| {
        loop {
            let (threads, _, _) = process();
            THREAD_PEAK.fetch_max(threads, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

fn report(label: &str, since: Instant) {
    let (threads, rss, cpu) = process();
    println!(
        "[{:>7.1}s] {label}: {threads} threads (peak {}), {} MB resident, {cpu:.1} s CPU",
        since.elapsed().as_secs_f64(),
        THREAD_PEAK.load(Ordering::Relaxed),
        rss / 1024
    );
}

struct Rows(Mutex<Option<TimelineUpdate>>);

impl TimelineListener for Rows {
    fn on_update(&self, update: TimelineUpdate) {
        *self.0.lock().unwrap() = Some(update);
    }
    fn on_typing(&self, _: Vec<Reader>) {}
}

fn arg(name: &str, default: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned()).unwrap_or_else(|| default.into())
}

/// Waits until the list has stopped changing for `quiet`, or `limit` passes.
async fn settle(probe: &Probe, quiet: Duration, limit: Duration) -> Duration {
    let start = Instant::now();
    let mut last = (probe.list_calls.load(Ordering::Relaxed), Instant::now());
    while start.elapsed() < limit {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let calls = probe.list_calls.load(Ordering::Relaxed);
        if calls != last.0 {
            last = (calls, Instant::now());
        } else if last.1.elapsed() >= quiet {
            return last.1 - start;
        }
    }
    limit
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let dir = PathBuf::from(arg("--dir", "/Volumes/slukedev/xenia-scratch-scale/core"));
    let matrix: usize = arg("--matrix", "12").parse().unwrap();
    let xmpp: usize = arg("--xmpp", "6").parse().unwrap();
    let idle: u64 = arg("--idle", "60").parse().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let secrets = Arc::new(FileSecrets::open(dir.join("secrets.json")));
    let cold = !secrets.map.lock().unwrap().is_empty();
    let config = ClientConfig {
        data_dir: dir.join("data").to_string_lossy().into(),
        cache_dir: dir.join("cache").to_string_lossy().into(),
        device_name: "Xenia stress".into(),
        user_agent: "Xenia/stress".into(),
        default_server: "localhost:8008".into(),
        srv_resolver: None,
        index_dir: None,
    };
    let probe = Arc::new(Probe::default());
    sample_threads();
    let t0 = Instant::now();
    *probe.t0.lock().unwrap() = Some(t0);
    report("before start", t0);
    let messenger = Messenger::new(config, secrets.clone(), probe.clone());
    messenger.clone().start().await;
    report("started", t0);

    if cold {
        println!("cold start of {} saved accounts", messenger.accounts().len());
    } else {
        let mut credentials = Vec::new();
        for i in 1..=matrix {
            credentials.push(AccountCredentials::Matrix {
                server: "localhost:8008".into(),
                username: format!("stress{i:02}"),
                password: PASSWORD.into(),
            });
        }
        for i in 1..=xmpp {
            credentials.push(AccountCredentials::Xmpp {
                address: format!("xstress{i:02}@localhost"),
                password: PASSWORD.into(),
            });
        }
        for c in credentials {
            let name = match &c {
                AccountCredentials::Matrix { username, .. } => username.clone(),
                AccountCredentials::Xmpp { address, .. } => address.clone(),
                _ => unreachable!(),
            };
            let started = Instant::now();
            let appearance = AccountAppearance { name: String::new(), color: 0, symbol: String::new() };
            match messenger.clone().add_account(c, appearance).await {
                Ok(_) => {
                    println!("added {name} in {:.2}s; list has {} rows", started.elapsed().as_secs_f64(), probe.rows())
                }
                Err(e) => println!("adding {name} failed after {:.2}s: {e:?}", started.elapsed().as_secs_f64()),
            }
            report("  after add", t0);
        }
    }
    if let Some(at) = *probe.first_list.lock().unwrap() {
        println!("first loaded list after {:.2}s", (at - t0).as_secs_f64());
    }

    let calls_before = probe.list_calls.load(Ordering::Relaxed);
    let settled = settle(&probe, Duration::from_secs(15), Duration::from_secs(900)).await;
    println!(
        "lists settled {:.1}s after the last sign-in ({} list sends meanwhile), {} rows together",
        settled.as_secs_f64(),
        probe.list_calls.load(Ordering::Relaxed) - calls_before,
        probe.rows()
    );
    for a in probe.accounts.lock().unwrap().iter() {
        let counts = probe.list.lock().unwrap().as_ref().and_then(|s| {
            s.accounts.iter().find(|l| l.account_id == a.id).map(|l| {
                let all: Vec<_> = l.list.pins.iter().chain(&l.list.rows).collect();
                let invites = all.iter().filter(|r| r.is_invite).count();
                let dms = all.iter().filter(|r| r.is_dm).count();
                (all.len(), dms, invites, l.list.archived.len())
            })
        });
        println!("  {:<28} {:?} {:?} (rows, dms, invites, archived)={counts:?}", a.title, a.state, a.connection);
    }
    report("synced", t0);
    for (title, at) in probe.connected_at.lock().unwrap().iter() {
        if title.contains("Heavy") {
            println!("heavy account Connected after {at:.1}s");
        }
    }

    // Idle: nothing should run.
    let (_, rss_a, cpu_a) = process();
    let (lists_a, accounts_a, rows_a) = (
        probe.list_calls.load(Ordering::Relaxed),
        probe.account_calls.load(Ordering::Relaxed),
        probe.list_rows_sent.load(Ordering::Relaxed),
    );
    tokio::time::sleep(Duration::from_secs(idle)).await;
    let (threads, rss_b, cpu_b) = process();
    println!(
        "idle {idle}s: {:.2}% CPU, {} list sends ({} rows), {} account sends, {threads} threads, memory {} -> {} MB",
        (cpu_b - cpu_a) / idle as f64 * 100.0,
        probe.list_calls.load(Ordering::Relaxed) - lists_a,
        probe.list_rows_sent.load(Ordering::Relaxed) - rows_a,
        probe.account_calls.load(Ordering::Relaxed) - accounts_a,
        rss_a / 1024,
        rss_b / 1024
    );

    // Filters across every account.
    for (label, query) in [
        ("text \"a\"", ListQuery { text: "a".into(), ..Default::default() }),
        ("text \"山田\"", ListQuery { text: "山田".into(), ..Default::default() }),
        ("unread", ListQuery { filter: ListFilter::Unread, ..Default::default() }),
        ("all", ListQuery::default()),
    ] {
        let started = Instant::now();
        messenger.set_list_query(query).await;
        println!("set_list_query {label}: {:.1} ms, {} rows", started.elapsed().as_secs_f64() * 1000.0, probe.rows());
    }

    // Search everywhere.
    for words in ["Paragraph", "Sounds good", "zzzznotfound"] {
        let started = Instant::now();
        match messenger
            .search_messages(
                words.into(),
                SearchScope::Accounts { accounts: vec![], kind: None },
                SearchFilters::default(),
            )
            .await
        {
            Ok(search) => match tokio::time::timeout(Duration::from_secs(30), search.clone().next_batch()).await {
                Ok(first) => println!(
                    "search \"{words}\": first batch {:?} hits in {:.0} ms",
                    first.as_ref().map(|b| b.as_ref().map_or(0, Vec::len)),
                    started.elapsed().as_secs_f64() * 1000.0
                ),
                Err(_) => println!("search \"{words}\": no first batch after 30 s"),
            },
            Err(e) => println!("search \"{words}\" failed: {e:?}"),
        }
    }

    // Live traffic: messages arriving in the heavy account's rooms while the app filters and searches.
    let traffic_seconds = 60;
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/dev/traffic-stress.mjs");
    match Command::new("node")
        .args([script, "--rate", "5", "--seconds", &traffic_seconds.to_string()])
        .stdout(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut traffic) => {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let (_, rss_a, cpu_a) = process();
            let (calls_a, rows_a, started) = (
                probe.list_calls.load(Ordering::Relaxed),
                probe.list_rows_sent.load(Ordering::Relaxed),
                Instant::now(),
            );
            for (label, query) in
                [("text \"a\"", ListQuery { text: "a".into(), ..Default::default() }), ("all", ListQuery::default())]
            {
                let at = Instant::now();
                messenger.set_list_query(query).await;
                println!("during traffic: set_list_query {label}: {:.1} ms", at.elapsed().as_secs_f64() * 1000.0);
            }
            for words in ["Sounds good", "zzzznotfound"] {
                let at = Instant::now();
                let scope = SearchScope::Accounts { accounts: vec![], kind: None };
                match messenger.search_messages(words.into(), scope, SearchFilters::default()).await {
                    Ok(search) => {
                        match tokio::time::timeout(Duration::from_secs(30), search.clone().next_batch()).await {
                            Ok(first) => println!(
                                "during traffic: search \"{words}\": {:?} hits in {:.0} ms",
                                first.as_ref().map(|b| b.as_ref().map_or(0, Vec::len)),
                                at.elapsed().as_secs_f64() * 1000.0
                            ),
                            Err(_) => println!("during traffic: search \"{words}\": nothing after 30 s"),
                        }
                    }
                    Err(e) => println!("during traffic: search \"{words}\" failed: {e:?}"),
                }
            }
            let _ = tokio::task::spawn_blocking(move || traffic.wait()).await;
            let secs = started.elapsed().as_secs_f64();
            let (_, rss_b, cpu_b) = process();
            println!(
                "traffic {secs:.0}s: {:.1} list sends/s, {:.0} summaries/s, {:.1}% CPU, memory {} -> {} MB",
                (probe.list_calls.load(Ordering::Relaxed) - calls_a) as f64 / secs,
                (probe.list_rows_sent.load(Ordering::Relaxed) - rows_a) as f64 / secs,
                (cpu_b - cpu_a) / secs * 100.0,
                rss_a / 1024,
                rss_b / 1024
            );
            report("after traffic", t0);
        }
        Err(e) => println!("traffic didn't start: {e}"),
    }

    // The 20,000 message room: open it, then page back for a while.
    let history = probe.list.lock().unwrap().as_ref().and_then(|s| {
        s.together
            .rows
            .iter()
            .chain(&s.together.pins)
            .find(|r| r.name.contains("(history)") || r.name.starts_with("History 1"))
            .cloned()
    });
    if let Some(room) = history {
        let rows = Arc::new(Rows(Mutex::new(None)));
        let started = Instant::now();
        let conversation = ConversationRef { account_id: room.account_id.clone(), id: room.id.clone() };
        let timeline = messenger.timeline(conversation, TimelineFocus::Live, rows.clone()).await.unwrap();
        while !rows.0.lock().unwrap().as_ref().is_some_and(|u| u.is_ready) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        println!(
            "opened \"{}\" in {:.0} ms",
            room.name.chars().take(40).collect::<String>(),
            started.elapsed().as_secs_f64() * 1000.0
        );
        let paging = Instant::now();
        let mut pages = 0;
        while paging.elapsed() < Duration::from_secs(120) {
            let page = Instant::now();
            let before = rows.0.lock().unwrap().as_ref().map_or(0, |u| u.rows.len());
            timeline.load_older().await;
            // Older builds answer at once while a page is loading: wait for the rows then.
            let grown = || rows.0.lock().unwrap().as_ref().is_some_and(|u| u.rows.len() != before || u.is_at_start);
            while !grown() && page.elapsed() < Duration::from_secs(20) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            pages += 1;
            let (count, at_start) =
                rows.0.lock().unwrap().as_ref().map_or((0, false), |u| (u.rows.len(), u.is_at_start));
            if pages % 10 == 0 || at_start {
                println!("  page {pages}: {count} rows, last page {:.0} ms", page.elapsed().as_secs_f64() * 1000.0);
            }
            if at_start {
                break;
            }
        }
        let (count, secs) =
            (rows.0.lock().unwrap().as_ref().map_or(0, |u| u.rows.len()), paging.elapsed().as_secs_f64());
        println!("paged back to {count} rows in {secs:.1}s ({:.0} rows/s)", count as f64 / secs);
        report("after paging", t0);
    }
    report("done", t0);
}
