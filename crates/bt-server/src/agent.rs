//! For the engine in a visitor's browser. What is open is checked again at every request, so a change by the admin works at once.

use crate::limits::address;
use crate::{broken, problem, App, Me};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bt_data::{DayKey, Kind, Source};
use bt_strategy::{Job, Outcome, Progress, Settings};
use chrono::NaiveDate;
use serde_json::json;
use std::sync::Arc;
use tokio::task::block_in_place;

const PART: u32 = 128 * 1024;

type Shared = State<Arc<App>>;

pub fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/job", get(job))
        .route("/progress", post(progress))
        .route("/day/{id}/{lease}/{kind}/{date}/{expiry}", get(day))
        // A result with a few hundred thousand trades fits.
        .route("/result", post(result).layer(DefaultBodyLimit::max(40 << 20)))
}

/// The next backtest to run, or 204 if there is none.
async fn job(State(app): Shared, Me(u): Me) -> Response {
    while let Some((id, lease, settings)) = block_in_place(|| app.runs.take(&app.db, &u.name)) {
        // What is open may have changed while it waited.
        let s = Settings::parse(&settings.to_string()).map_err(|e| format!("{e:#}"));
        match s.and_then(|s| u.allows(&s).map(|()| s)) {
            Ok(s) => {
                let [trading_days, expiry_dates] = app.calendar_files.clone();
                let last_day = app.store.last_day(&s.index).map(|d| d.min(u.to));
                let expiries = app.store.expiries(&s.index);
                return Json(Job { id, lease, settings, expiries, last_day, trading_days, expiry_dates, data: app.store.id().into() }).into_response();
            }
            Err(why) => {
                block_in_place(|| app.runs.finish(&app.db, &u.name, id, &lease, 0.0, Err(why)));
            }
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

fn lost() -> Response {
    problem(StatusCode::CONFLICT, "this backtest is no longer yours")
}

async fn progress(State(app): Shared, Me(u): Me, Json(p): Json<Progress>) -> Response {
    if app.runs.progress(&u.name, p.id, &p.lease, p.done, p.all) { Json(json!({})).into_response() } else { lost() }
}

/// One day of prices, for a backtest that is running on this PC: only its index, only its dates, and only within the
/// user's access.
async fn day(State(app): Shared, Me(u): Me, headers: HeaderMap, Path((id, lease, kind, date, expiry)): Path<(u64, String, String, NaiveDate, String)>) -> Response {
    let Some(settings) = app.runs.settings(&u.name, id, &lease) else { return lost() };
    let s = match Settings::parse(&settings.to_string()) {
        Ok(s) => s,
        Err(e) => return broken(e),
    };
    if let Err(why) = u.allows(&s) {
        return problem(StatusCode::FORBIDDEN, why);
    }
    if date < s.from || date > s.to {
        return problem(StatusCode::FORBIDDEN, "this day is not part of the backtest");
    }
    let (kind, expiry) = match (kind.as_str(), expiry.as_str()) {
        ("spot", "-") => (Kind::Spot, None),
        ("options", e) if e.parse::<NaiveDate>().is_ok() => (Kind::Options, e.parse().ok()),
        _ => return problem(StatusCode::NOT_FOUND, "no such prices"),
    };
    let key = DayKey { underlying: s.index, kind, date, expiry };
    let Some(size) = app.store.size(&key) else {
        return ().into_response(); // empty: there are no prices
    };
    if !app.limits.send(&address(&headers), size as u64) {
        return problem(StatusCode::TOO_MANY_REQUESTS, "your internet connection has used its prices for today; try again tomorrow");
    }
    // Sent exactly as stored, so a request costs the server next to nothing.
    let parts = futures_util::stream::try_unfold((app, key, 0), move |(app, key, at)| async move {
        if at >= size {
            return Ok(None);
        }
        match block_in_place(|| app.store.read_part(&key, at, PART)) {
            Ok(bytes) => Ok(Some((Bytes::from(bytes), (app, key, at.saturating_add(PART))))),
            Err(e) => {
                eprintln!("error: {e:#}");
                Err(std::io::Error::other("cannot read prices"))
            }
        }
    });
    let headers = [(header::CONTENT_TYPE, "application/octet-stream".into()), (header::CONTENT_LENGTH, size.to_string())];
    (headers, Body::from_stream(parts)).into_response()
}

async fn result(State(app): Shared, Me(u): Me, Json(o): Json<Outcome>) -> Response {
    match block_in_place(|| app.runs.finish(&app.db, &u.name, o.id, &o.lease, o.seconds, o.result)) {
        None => lost(),
        Some(Ok(())) => Json(json!({})).into_response(),
        Some(Err(e)) => broken(e),
    }
}
