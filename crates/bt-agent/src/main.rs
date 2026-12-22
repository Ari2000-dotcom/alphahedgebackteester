//! Runs on a user's PC. It asks the server for backtests, runs them with this PC's processor, and sends back the result.
//!
//! Prices are only ever held in RAM. This program must never write a file.

mod http;
mod ram;

use anyhow::{bail, ensure, Context, Result};
use bt_data::{decode_day, Calendar, Day, DayKey, Source};
use bt_strategy::{run_backtest, Job, Outcome, Progress, Rows, Settings};
use chrono::NaiveDate;
use http::{Answer, Http};
use ram::Ram;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> Result<()> {
    let server = std::env::args().nth(1).or(std::env::var("BT_SERVER").ok()).unwrap_or("http://127.0.0.1:8787".into());
    let key = match std::env::var("BT_KEY") {
        Ok(k) => k,
        Err(_) => {
            print!("Paste your access key and press Enter: ");
            std::io::stdout().flush()?;
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            line
        }
    };
    let http = Http::new(&server, key.trim())?;
    let gb: f64 = std::env::var("BT_RAM_GB").map_or(Ok(2.0), |v| v.parse()).context("BT_RAM_GB must be a number")?;
    // One core stays free for the rest of the PC.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1));
    rayon::ThreadPoolBuilder::new().num_threads(threads).build_global()?;
    println!("Using {threads} processor threads and up to {gb} GB of RAM for prices. Nothing is saved on this PC.");

    let ram = Ram::new((gb.clamp(0.0, 1024.0) * 1e9) as usize);
    let (mut connected, mut wait) = (false, 1);
    loop {
        match http.get("/agent/job", Duration::from_secs(40)) {
            Ok(Answer { status: 401 | 403, .. }) => bail!("the server does not accept this access key"),
            Ok(a @ Answer { status: 200 | 204, .. }) => {
                if !connected {
                    println!("Connected to {server}. Keep this window open while you test on the website.");
                }
                (connected, wait) = (true, 1);
                if a.status == 200 {
                    let job: Job = serde_json::from_slice(&a.body).context("the server and this program have different versions")?;
                    work(&http, &ram, job);
                } else {
                    std::thread::sleep(Duration::from_millis(500));
                }
                continue;
            }
            Ok(a) => eprintln!("the server answered with error {}", a.status),
            Err(e) => eprintln!("cannot reach the server: {e:#}"),
        }
        connected = false;
        std::thread::sleep(Duration::from_secs(wait));
        wait = (wait * 2).min(30);
    }
}

fn work(http: &Http, ram: &Ram, job: Job) {
    let (done, all, stop) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
    let t = Instant::now();
    ram.start(&job.data);
    let remote = Remote { http, ram, job: &job, stop: &stop, bytes: AtomicU64::new(0) };
    println!("Running backtest {}...", job.id);
    let result = std::thread::scope(|s| {
        let (ended, wait) = mpsc::channel::<()>();
        let (done, all, stop, job) = (&done, &all, &stop, &job);
        // Tells the server every second that this PC is still at work, also while a slow download holds up the days.
        s.spawn(move || {
            while let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(Duration::from_secs(1)) {
                let p = Progress { id: job.id, lease: job.lease.clone(), done: done.load(Relaxed), all: all.load(Relaxed) };
                // 200 means go on. No answer at all is not a reason to stop: the network may come back.
                if http.post("/agent/progress", &p, Duration::from_secs(10)).is_ok_and(|a| matches!(a.status, 401 | 403 | 409)) {
                    stop.store(true, Relaxed);
                }
            }
        });
        let result = catch_unwind(AssertUnwindSafe(|| {
            let settings = Settings::parse(&job.settings.to_string())?;
            let calendar = Calendar::parse(&job.trading_days, &job.expiry_dates)?;
            run_backtest(&remote, &calendar, &settings, |d, n| {
                all.store(n, Relaxed);
                done.fetch_max(d, Relaxed);
                !stop.load(Relaxed)
            })
        }));
        drop(ended);
        result.unwrap_or_else(|_| Err(anyhow::anyhow!("the engine stopped unexpectedly")))
    });
    let seconds = t.elapsed().as_secs_f64();
    if stop.load(Relaxed) {
        println!("Stopped.");
        return;
    }
    match &result {
        Ok(r) => println!("Finished {} days in {seconds:.1} s, {:.0} MB received.", r.days.len(), remote.bytes.load(Relaxed) as f64 / 1e6),
        Err(e) => println!("Failed: {e:#}"),
    }
    let outcome = Outcome { id: job.id, lease: job.lease.clone(), seconds, result: result.map(|r| Rows::of(&r)).map_err(|e| format!("{e:#}")) };
    for pause in [1, 2, 5, 10, 20, 30] {
        match http.post("/agent/result", &outcome, Duration::from_secs(120)) {
            // 409: the server has the result already, or gave the job to another PC.
            Ok(a) if matches!(a.status, 200 | 409) => return,
            Ok(a) if matches!(a.status, 401 | 403 | 413) => return eprintln!("the server refused the result (error {})", a.status),
            Ok(a) => eprintln!("the server answered with error {}", a.status),
            Err(e) => eprintln!("cannot send the result: {e:#}"),
        }
        std::thread::sleep(Duration::from_secs(pause));
    }
}

/// Days from the server, for one job.
struct Remote<'a> {
    http: &'a Http,
    ram: &'a Ram,
    job: &'a Job,
    stop: &'a AtomicBool,
    bytes: AtomicU64,
}

impl Remote<'_> {
    fn download(&self, address: &str) -> Result<Vec<u8>> {
        let mut last = String::new();
        for pause in [1, 3, 8, 0] {
            ensure!(!self.stop.load(Relaxed), "stopped");
            match self.http.get(address, Duration::from_secs(120)) {
                Ok(a) if a.status == 200 => {
                    self.bytes.fetch_add(a.body.len() as u64, Relaxed);
                    return Ok(a.body);
                }
                Ok(a) if (400..500).contains(&a.status) => bail!("{}", a.problem()),
                Ok(a) => last = a.problem(),
                Err(e) => last = format!("{e:#}"),
            }
            std::thread::sleep(Duration::from_secs(pause));
        }
        bail!("cannot get prices from the server: {last}")
    }
}

impl Source for Remote<'_> {
    fn expiries(&self, _index: &str) -> Vec<NaiveDate> {
        self.job.expiries.clone()
    }

    fn last_day(&self, _index: &str) -> Option<NaiveDate> {
        self.job.last_day
    }

    fn load(&self, key: &DayKey) -> Result<Option<Day>> {
        let expiry = key.expiry.map_or("-".into(), |e| e.to_string());
        let name = format!("{}/{}/{}/{expiry}", key.underlying, key.kind.folder(), key.date);
        let packed = match self.ram.get(&name) {
            Some(p) => p,
            None => {
                let address = format!("/agent/day/{}/{}/{}/{}/{expiry}", self.job.id, self.job.lease, key.kind.folder(), key.date);
                self.ram.put(name, self.download(&address)?)
            }
        };
        if packed.is_empty() {
            return Ok(None);
        }
        // The day carries its own checksum, which is checked here.
        decode_day(&packed).map(Some).context("a day arrived damaged")
    }
}
