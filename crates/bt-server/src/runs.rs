//! The backtests of each user. All that a user starts run side by side. The server never runs one: it hands them to the browser of the user.

use crate::db::Db;
use crate::users::secret;
use anyhow::Result;
use bt_strategy::{Rows, Totals};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A browser that has not reported for this long has lost its run, which then waits again.
const LOST: Duration = Duration::from_secs(15);
const MAX_TRIES: u32 = 5;
/// Of each user. The oldest is deleted when a new one is added, so that the disk cannot fill up.
const KEEP: usize = 100;
/// Of everybody together: backtests, and rows of trades and days (about 6 GB). Then the oldest is deleted.
const KEEP_ALL: usize = 20_000;
const KEEP_ROWS: usize = 50_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Waiting,
    Running,
    Done,
    Failed,
    Stopped,
}

impl Status {
    pub fn text(self) -> &'static str {
        match self {
            // A run in progress is not stored as such: after a restart it starts again.
            Status::Waiting | Status::Running => "waiting",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "done" => Status::Done,
            "failed" => Status::Failed,
            "stopped" => Status::Stopped,
            _ => Status::Waiting,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Info {
    /// Milliseconds since 1970 at which the run was asked for; also its number.
    pub id: u64,
    pub name: String,
    pub status: Status,
    pub error: Option<String>,
    pub totals: Option<Totals>,
    pub seconds: Option<f64>,
    /// Chosen by the browser. The same key gives the same run, so a repeated click or request starts nothing new.
    #[serde(skip)]
    pub key: String,
    pub settings: Value,
}

struct Run {
    info: Info,
    done: usize,
    all: usize,
    /// While running: the secret of the PC that has it, and when it last reported.
    lease: Option<(String, Instant)>,
    tries: u32,
}

#[derive(Serialize)]
pub struct View {
    #[serde(flatten)]
    info: Info,
    done: usize,
    all: usize,
}

#[derive(Default)]
struct Mine {
    runs: BTreeMap<u64, Run>,
}

#[derive(Default)]
struct State {
    users: HashMap<String, Mine>,
    last: u64,
}

pub enum Added {
    Yes(u64),
    Full,
}

pub struct Runs(Mutex<State>);

fn end(db: &Db, info: &mut Info, status: Status, error: Option<String>) {
    info.status = status;
    info.error = error;
    if let Err(e) = db.end_run(info, &Rows::default()) {
        eprintln!("run {}: cannot store how it ended: {e:#}", info.id);
    }
}

impl Runs {
    pub fn open(db: &Db) -> Result<Self> {
        let mut s = State::default();
        for (user, info) in db.runs()? {
            s.last = s.last.max(info.id);
            s.users.entry(user).or_default().runs.insert(info.id, Run { info, done: 0, all: 0, lease: None, tries: 0 });
        }
        Ok(Self(Mutex::new(s)))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `settings` must already be valid and allowed.
    pub fn add(&self, db: &Db, user: &str, key: String, name: String, settings: Value) -> Result<Added> {
        let mut s = self.state();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let id = now.max(s.last + 1);
        s.make_room(db, KEEP_ALL, KEEP_ROWS)?;
        let mine = s.users.entry(user.into()).or_default();
        if let Some(same) = mine.runs.values().find(|r| r.info.key == key) {
            return Ok(Added::Yes(same.info.id));
        }
        if mine.runs.values().filter(|r| matches!(r.info.status, Status::Waiting | Status::Running)).count() >= KEEP {
            return Ok(Added::Full);
        }
        while mine.runs.len() >= KEEP {
            let old = mine.runs.values().find(|r| !matches!(r.info.status, Status::Waiting | Status::Running)).map(|r| r.info.id);
            let Some(old) = old else { break };
            db.delete_run(old)?;
            mine.runs.remove(&old);
        }
        let info = Info { id, name, status: Status::Waiting, error: None, totals: None, seconds: None, key, settings };
        db.add_run(user, &info)?;
        mine.runs.insert(id, Run { info, done: 0, all: 0, lease: None, tries: 0 });
        s.last = id;
        Ok(Added::Yes(id))
    }

    /// Newest first.
    pub fn list(&self, db: &Db, user: &str) -> Vec<View> {
        let mut s = self.state();
        let Some(mine) = s.users.get_mut(user) else { return vec![] };
        mine.find_lost(db);
        mine.runs.values().rev().map(|r| View { info: r.info.clone(), done: r.done, all: r.all }).collect()
    }

    /// False if the user has no such run, or it has already ended.
    pub fn stop(&self, db: &Db, user: &str, id: u64) -> bool {
        let mut s = self.state();
        let Some(run) = s.users.get_mut(user).and_then(|m| m.runs.get_mut(&id)) else { return false };
        if !matches!(run.info.status, Status::Waiting | Status::Running) {
            return false;
        }
        // Without its lease, the PC is told to stop at its next report.
        run.lease = None;
        end(db, &mut run.info, Status::Stopped, None);
        true
    }

    /// A run that no browser has yet, for the user's PC.
    pub fn take(&self, db: &Db, user: &str) -> Option<(u64, String, Value)> {
        let mut s = self.state();
        let mine = s.users.get_mut(user)?;
        mine.find_lost(db);
        let run = mine.runs.values_mut().find(|r| r.info.status == Status::Waiting)?;
        let lease = secret();
        run.info.status = Status::Running;
        run.lease = Some((lease.clone(), Instant::now()));
        run.tries += 1;
        (run.done, run.all) = (0, 0);
        Some((run.info.id, lease, run.info.settings.clone()))
    }

    /// Runs `f` on a run that this PC still holds.
    fn held<T>(&self, user: &str, id: u64, lease: &str, f: impl FnOnce(&mut Run) -> T) -> Option<T> {
        let mut s = self.state();
        let mine = s.users.get_mut(user)?;
        let run = mine.runs.get_mut(&id).filter(|r| r.lease.as_ref().is_some_and(|l| l.0 == lease))?;
        run.lease = Some((lease.into(), Instant::now()));
        Some(f(run))
    }

    /// False tells the PC to stop.
    pub fn progress(&self, user: &str, id: u64, lease: &str, done: usize, all: usize) -> bool {
        self.held(user, id, lease, |r| (r.done, r.all) = (done, all)).is_some()
    }

    pub fn settings(&self, user: &str, id: u64, lease: &str) -> Option<Value> {
        self.held(user, id, lease, |r| r.info.settings.clone())
    }

    /// None if this PC no longer holds the run.
    pub fn finish(&self, db: &Db, user: &str, id: u64, lease: &str, seconds: f64, result: Result<Rows, String>) -> Option<Result<()>> {
        self.held(user, id, lease, |run| {
            let mut info = run.info.clone();
            info.seconds = Some(seconds);
            match result {
                Ok(rows) => {
                    info.status = Status::Done;
                    // Added up here, so that the totals always belong to the stored trades.
                    info.totals = Some(rows.totals());
                    db.end_run(&info, &rows)?;
                    run.info = info;
                }
                Err(e) => {
                    run.info.seconds = info.seconds;
                    end(db, &mut run.info, Status::Failed, Some(e.chars().take(500).collect()));
                }
            }
            run.lease = None;
            Ok(())
        })
    }

    pub fn is_done(&self, user: &str, id: u64) -> bool {
        self.state().users.get(user).and_then(|m| m.runs.get(&id)).is_some_and(|r| r.info.status == Status::Done)
    }
}

impl State {
    fn make_room(&mut self, db: &Db, runs: usize, rows: usize) -> Result<()> {
        let size = |r: &Run| r.info.totals.as_ref().map_or(0, |t| t.trades + t.days + t.skipped.values().sum::<usize>());
        let all = || self.users.values().flat_map(|m| m.runs.values());
        let (mut n, mut total) = (all().count(), all().map(size).sum::<usize>());
        if n < runs && total < rows {
            return Ok(());
        }
        let ended = |r: &&Run| !matches!(r.info.status, Status::Waiting | Status::Running);
        let mut old: Vec<(u64, usize, String)> =
            self.users.iter().flat_map(|(u, m)| m.runs.values().filter(ended).map(|r| (r.info.id, size(r), u.clone()))).collect();
        old.sort_unstable();
        for (id, rows_of, user) in old {
            if n < runs && total < rows {
                break;
            }
            db.delete_run(id)?;
            if let Some(m) = self.users.get_mut(&user) {
                m.runs.remove(&id);
                if m.runs.is_empty() {
                    self.users.remove(&user);
                }
            }
            (n, total) = (n - 1, total - rows_of);
        }
        Ok(())
    }
}

impl Mine {
    fn find_lost(&mut self, db: &Db) {
        for r in self.runs.values_mut().filter(|r| r.lease.as_ref().is_some_and(|l| l.1.elapsed() > LOST)) {
            r.lease = None;
            if r.tries < MAX_TRIES {
                r.info.status = Status::Waiting;
            } else {
                end(db, &mut r.info, Status::Failed, Some("the page was closed or lost its connection five times".into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_go_first_whoever_they_belong_to() {
        let dir = std::env::temp_dir().join(format!("bt-server-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("t.duckdb")).unwrap();
        let runs = Runs::open(&db).unwrap();
        for (i, user) in ["a", "b", "a", "b", "c"].into_iter().enumerate() {
            let Added::Yes(id) = runs.add(&db, user, i.to_string(), String::new(), Value::Null).unwrap() else { panic!() };
            if user != "c" {
                runs.stop(&db, user, id);
            }
        }
        runs.state().make_room(&db, 3, usize::MAX).unwrap();
        let left = |u: &str| runs.list(&db, u).len();
        assert_eq!((left("a"), left("b"), left("c"), db.runs().unwrap().len()), (0, 1, 1, 2));
        // One that is still waiting is never deleted.
        runs.state().make_room(&db, 0, 0).unwrap();
        assert_eq!((left("b"), left("c")), (0, 1));
        drop((runs, db));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
