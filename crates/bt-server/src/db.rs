//! Users, backtests and their trades in one DuckDB file. Only this server may open it: DuckDB allows one writing program.
//! It holds no market prices. Money is in paise.

use crate::runs::{Info, Status};
use crate::users::User;
use anyhow::{Context, Result};
use bt_strategy::{DayRow, Rows, TradeRow};
use chrono::NaiveDate;
use duckdb::{params, Config, Connection, Row};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS users (
    name VARCHAR PRIMARY KEY, key_hash VARCHAR NOT NULL, admin BOOLEAN NOT NULL, blocked BOOLEAN NOT NULL,
    indexes VARCHAR NOT NULL, from_day DATE NOT NULL, to_day DATE NOT NULL);
CREATE TABLE IF NOT EXISTS runs (
    id UBIGINT PRIMARY KEY, user_name VARCHAR NOT NULL, name VARCHAR NOT NULL, status VARCHAR NOT NULL, error VARCHAR,
    key VARCHAR NOT NULL, settings VARCHAR NOT NULL, seconds DOUBLE, totals VARCHAR);
CREATE TABLE IF NOT EXISTS days (
    run_id UBIGINT NOT NULL, date DATE NOT NULL, expiry DATE NOT NULL, dte UINTEGER NOT NULL, trades UINTEGER NOT NULL,
    gross BIGINT NOT NULL, charges BIGINT NOT NULL, skipped VARCHAR, notes VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS trades (
    run_id UBIGINT NOT NULL, date DATE NOT NULL, dte UINTEGER NOT NULL, leg UINTEGER NOT NULL, n UINTEGER NOT NULL,
    action VARCHAR NOT NULL, side VARCHAR NOT NULL, expiry DATE NOT NULL, strike INTEGER NOT NULL, quantity BIGINT NOT NULL,
    entry_sec UINTEGER NOT NULL, entry INTEGER NOT NULL, exit_sec UINTEGER NOT NULL, exit INTEGER NOT NULL,
    reason VARCHAR NOT NULL, points INTEGER NOT NULL, gross BIGINT NOT NULL, charges BIGINT NOT NULL);";

pub struct Db(Mutex<Connection>);

fn day(r: &Row, i: usize) -> duckdb::Result<NaiveDate> {
    r.get(i)
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        // Nothing sent by a user can make the database read or write another file.
        let config = Config::default().max_memory("1GB")?.threads(2)?.enable_external_access(false)?;
        let c = Connection::open_with_flags(path, config)
            .with_context(|| format!("cannot open {}; is another bt-server running?", path.display()))?;
        c.execute_batch(TABLES)?;
        Ok(Self(Mutex::new(c)))
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn users(&self) -> Result<Vec<User>> {
        let c = self.lock();
        let mut q = c.prepare("SELECT name, key_hash, admin, blocked, indexes, from_day, to_day FROM users ORDER BY name")?;
        let rows = q.query_map([], |r| {
            Ok(User {
                name: r.get(0)?,
                key_hash: r.get(1)?,
                admin: r.get(2)?,
                blocked: r.get(3)?,
                indexes: r.get::<_, String>(4)?.split(',').filter(|s| !s.is_empty()).map(String::from).collect(),
                from: day(r, 5)?,
                to: day(r, 6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Adds the user, or replaces what is stored under the same name.
    pub fn save_user(&self, u: &User) -> Result<()> {
        self.lock().execute(
            "INSERT INTO users VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT (name) DO UPDATE SET key_hash = excluded.key_hash,
             admin = excluded.admin, blocked = excluded.blocked, indexes = excluded.indexes, from_day = excluded.from_day, to_day = excluded.to_day",
            params![u.name, u.key_hash, u.admin, u.blocked, u.indexes.join(","), u.from, u.to],
        )?;
        Ok(())
    }

    /// Every run, with the name of its user.
    pub fn runs(&self) -> Result<Vec<(String, Info)>> {
        let c = self.lock();
        let mut q = c.prepare("SELECT user_name, id, name, status, error, key, settings, seconds, totals FROM runs")?;
        let mut rows = q.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let (status, settings, totals): (String, String, Option<String>) = (r.get(3)?, r.get(6)?, r.get(8)?);
            out.push((
                r.get(0)?,
                Info {
                    id: r.get(1)?,
                    name: r.get(2)?,
                    status: Status::parse(&status),
                    error: r.get(4)?,
                    key: r.get(5)?,
                    settings: serde_json::from_str(&settings)?,
                    seconds: r.get(7)?,
                    totals: totals.map(|t| serde_json::from_str(&t)).transpose()?,
                },
            ));
        }
        Ok(out)
    }

    pub fn add_run(&self, user: &str, i: &Info) -> Result<()> {
        self.lock().execute(
            "INSERT INTO runs VALUES (?, ?, ?, ?, NULL, ?, ?, NULL, NULL)",
            params![i.id, user, i.name, i.status.text(), i.key, i.settings.to_string()],
        )?;
        Ok(())
    }

    /// Stores how a run ended. Everything is stored, or nothing.
    pub fn end_run(&self, i: &Info, rows: &Rows) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let totals = i.totals.as_ref().map(serde_json::to_string).transpose()?;
        tx.execute("UPDATE runs SET status = ?, error = ?, seconds = ?, totals = ? WHERE id = ?", params![i.status.text(), i.error, i.seconds, totals, i.id])?;
        let mut a = tx.appender("days")?;
        for d in &rows.days {
            a.append_row(params![i.id, d.date, d.expiry, d.dte, d.trades, d.gross, d.charges, d.skipped, d.notes])?;
        }
        a.flush()?;
        drop(a);
        let mut a = tx.appender("trades")?;
        for t in &rows.trades {
            a.append_row(params![i.id, t.date, t.dte, t.leg, t.n, t.action, t.side, t.expiry, t.strike, t.quantity, t.entry_sec, t.entry,
                t.exit_sec, t.exit, t.reason, t.points, t.gross, t.charges])?;
        }
        a.flush()?;
        drop(a);
        tx.commit()?;
        Ok(())
    }

    pub fn delete_run(&self, id: u64) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        for sql in ["DELETE FROM trades WHERE run_id = ?", "DELETE FROM days WHERE run_id = ?", "DELETE FROM runs WHERE id = ?"] {
            tx.execute(sql, [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn rows(&self, id: u64) -> Result<Rows> {
        let c = self.lock();
        let mut q = c.prepare("SELECT date, expiry, dte, trades, gross, charges, skipped, notes FROM days WHERE run_id = ? ORDER BY date")?;
        let days = q.query_map([id], |r| {
            Ok(DayRow { date: day(r, 0)?, expiry: day(r, 1)?, dte: r.get(2)?, trades: r.get(3)?, gross: r.get(4)?, charges: r.get(5)?, skipped: r.get(6)?, notes: r.get(7)? })
        })?;
        let days = days.collect::<Result<_, _>>()?;
        let mut q = c.prepare(
            "SELECT date, dte, leg, n, action, side, expiry, strike, quantity, entry_sec, entry, exit_sec, exit, reason, points, gross, charges
             FROM trades WHERE run_id = ? ORDER BY date, leg, n",
        )?;
        let trades = q.query_map([id], |r| {
            Ok(TradeRow {
                date: day(r, 0)?, dte: r.get(1)?, leg: r.get(2)?, n: r.get(3)?, action: r.get(4)?, side: r.get(5)?, expiry: day(r, 6)?,
                strike: r.get(7)?, quantity: r.get(8)?, entry_sec: r.get(9)?, entry: r.get(10)?, exit_sec: r.get(11)?, exit: r.get(12)?,
                reason: r.get(13)?, points: r.get(14)?, gross: r.get(15)?, charges: r.get(16)?,
            })
        })?;
        Ok(Rows { days, trades: trades.collect::<Result<_, _>>()? })
    }
}
