//! Compressed days kept in RAM while the program is open, so that a second test need not download them again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Default)]
struct State {
    days: HashMap<String, (Arc<[u8]>, u64)>,
    bytes: usize,
    job: u64,
    data: String,
}

pub struct Ram {
    state: Mutex<State>,
    max: usize,
}

impl Ram {
    pub fn new(max: usize) -> Self {
        Self { state: Mutex::default(), max }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Call before each job. Forgets everything if the server's data may have changed.
    pub fn start(&self, data: &str) {
        let mut s = self.state();
        s.job += 1;
        if s.data != data {
            s.days.clear();
            s.bytes = 0;
            s.data = data.into();
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<[u8]>> {
        let mut s = self.state();
        let job = s.job;
        let day = s.days.get_mut(name)?;
        day.1 = job;
        Some(day.0.clone())
    }

    /// Makes room by dropping days of earlier jobs. Days of the current job stay, because a test reads every day once:
    /// throwing them out for each other would leave nothing useful for the next one.
    pub fn put(&self, name: String, day: Vec<u8>) -> Arc<[u8]> {
        let day: Arc<[u8]> = day.into();
        let mut s = self.state();
        if s.bytes + day.len() > self.max {
            let old: Vec<String> = s.days.iter().filter(|d| d.1 .1 < s.job).map(|d| d.0.clone()).collect();
            for name in old {
                if s.bytes + day.len() <= self.max {
                    break;
                }
                if let Some(d) = s.days.remove(&name) {
                    s.bytes -= d.0.len();
                }
            }
        }
        if s.bytes + day.len() <= self.max && !s.days.contains_key(&name) {
            s.bytes += day.len();
            let job = s.job;
            s.days.insert(name, (day.clone(), job));
        }
        day
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_above_the_limit_and_old_jobs_go_first() {
        let r = Ram::new(10);
        r.start("v1");
        r.put("a".into(), vec![0; 6]);
        r.put("b".into(), vec![0; 6]); // no room, and "a" belongs to this job
        assert!(r.get("a").is_some() && r.get("b").is_none());
        r.start("v1");
        r.put("c".into(), vec![0; 6]);
        assert!(r.get("a").is_none() && r.get("c").is_some());
        r.put("d".into(), vec![0; 4]);
        assert_eq!(r.state().bytes, 10);
        r.start("v2");
        assert!(r.get("c").is_none() && r.state().bytes == 0);
    }
}
