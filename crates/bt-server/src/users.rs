//! Everybody may use the website. The admin decides which part of MarketDB is open to them.

use crate::db::Db;
use anyhow::Result;
use bt_strategy::Settings;
use chrono::NaiveDate;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

const SESSION: Duration = Duration::from_secs(12 * 3600);
const FIRST: NaiveDate = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();
const LAST: NaiveDate = NaiveDate::from_ymd_opt(2099, 12, 31).unwrap();

#[derive(Clone, Debug)]
pub struct User {
    pub name: String,
    /// The key itself is shown once and never stored.
    pub key_hash: String,
    pub admin: bool,
    pub blocked: bool,
    pub indexes: Vec<String>,
    pub from: NaiveDate,
    pub to: NaiveDate,
}

impl User {
    /// Whether the user may test these settings; otherwise says why not.
    pub fn allows(&self, s: &Settings) -> Result<(), String> {
        if !self.indexes.contains(&s.index) {
            return Err(format!("{} is not open for testing", s.index));
        }
        if s.from < self.from || s.to > self.to {
            return Err(format!("dates from {} to {} are open for testing", self.from, self.to));
        }
        Ok(())
    }
}

/// 256 random bits as text.
pub fn secret() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("Windows provides random numbers");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hash(secret: &str) -> String {
    blake3::hash(secret.as_bytes()).to_hex().to_string()
}

/// The two rows of the table: the admin, and what every visitor may do.
pub const ADMIN: &str = "admin";
const EVERYONE: &str = "everyone";

pub struct Users {
    all: RwLock<HashMap<String, User>>,
    /// Hash of the admin's cookie -> the key used, and when it ends.
    sessions: Mutex<HashMap<String, (String, Instant)>>,
}

impl Users {
    /// `indexes` is what visitors may test at the very first start.
    pub fn open(db: &Db, indexes: Vec<String>) -> Result<Self> {
        let all = db.users()?.into_iter().map(|u| (u.name.clone(), u)).collect();
        let users = Self { all: RwLock::new(all), sessions: Mutex::default() };
        if users.get(EVERYONE).is_none() {
            users.save(db, User { name: EVERYONE.into(), key_hash: String::new(), admin: false, blocked: false, indexes, from: FIRST, to: LAST })?;
        }
        Ok(users)
    }

    pub fn get(&self, name: &str) -> Option<User> {
        self.all.read().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }

    /// What visitors may do. `blocked` means that the website is closed.
    pub fn everyone(&self) -> User {
        self.get(EVERYONE).expect("made at the start")
    }

    pub fn save(&self, db: &Db, u: User) -> Result<()> {
        db.save_user(&u)?;
        self.all.write().unwrap_or_else(|e| e.into_inner()).insert(u.name.clone(), u);
        Ok(())
    }

    /// Gives the admin a new key and returns it. The old one stops working at once.
    pub fn new_key(&self, db: &Db, indexes: Vec<String>) -> Result<String> {
        let key = secret();
        self.save(db, User { name: ADMIN.into(), key_hash: hash(&key), admin: true, blocked: false, indexes, from: FIRST, to: LAST })?;
        Ok(key)
    }

    pub fn admin(&self, key: &str) -> Option<User> {
        self.get(ADMIN).filter(|u| u.key_hash == hash(key))
    }

    /// Returns the cookie value.
    pub fn log_in(&self, admin: &User) -> String {
        let cookie = secret();
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        s.retain(|_, v| v.1 > Instant::now());
        s.insert(hash(&cookie), (admin.key_hash.clone(), Instant::now() + SESSION));
        cookie
    }

    pub fn log_out(&self, cookie: &str) {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&hash(cookie));
    }

    pub fn by_session(&self, cookie: &str) -> Option<User> {
        let (key_hash, end) = self.sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&hash(cookie))?.clone();
        self.get(ADMIN).filter(|u| end > Instant::now() && u.key_hash == key_hash)
    }

    /// Somebody who opened the website. The cookie is a random secret made at the first visit; it only serves to show
    /// each browser its own backtests, and nothing is stored about it.
    pub fn visitor(&self, cookie: &str) -> Option<User> {
        let good = cookie.len() == 64 && cookie.bytes().all(|b| b.is_ascii_hexdigit());
        good.then(|| User { name: format!("visitor {}", &hash(cookie)[..32]), ..self.everyone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_given_indexes_and_period() {
        let d = |s: &str| s.parse().unwrap();
        let u = User { name: "a".into(), key_hash: String::new(), admin: false, blocked: false, indexes: vec!["NIFTY".into()], from: d("2024-01-01"), to: d("2024-12-31") };
        let ask = |index: &str, from: &str, to: &str| {
            let s = format!(r#"{{"index":"{index}","from":"{from}","to":"{to}","entry":"09:30","exit":"15:15","fill":"trigger","legs":[{{"action":"sell","type":"CE","strike":"atm"}}]}}"#);
            u.allows(&Settings::parse(&s).unwrap()).is_ok()
        };
        assert!(ask("NIFTY", "2024-01-01", "2024-12-31"));
        assert!(!ask("NIFTY", "2023-12-31", "2024-06-30") && !ask("NIFTY", "2024-06-01", "2025-01-01") && !ask("SENSEX", "2024-01-01", "2024-02-01"));
    }
}
