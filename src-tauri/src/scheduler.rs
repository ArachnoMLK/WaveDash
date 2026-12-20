//! Periodic refresh of the followed accounts.
use crate::db::{self, Account};
use crate::settings::Read;
use crate::{events, milestones, plugins::manager, providers};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Refreshes an account and saves the result; any error is kept for display.
pub fn refresh_account(a: &Account) {
    let prev = db::get_latest(a.id);
    match if a.demo { Ok(providers::demo(&prev)) } else { providers::fetch(&a.platform, &a.external_id) } {
        Ok(r) => {
            // Milestones are compared before saving the new reading.
            milestones::process_refresh(a, &prev, &r.metrics);
            db::insert_snapshots(a.id, &r.metrics, crate::util::now_ms());
            db::save_items(a.id, &r.items);
            db::mark_sync(a.id, None);
        }
        Err(code) => db::mark_sync(a.id, Some(code)),
    }
}

pub fn refresh_all() {
    let accounts = db::list_accounts();
    std::thread::scope(|s| for a in &accounts { s.spawn(move || refresh_account(a)); });
    manager::refresh_all();
    events::emit("data:updated", Value::Null);
}

static GENERATION: AtomicU64 = AtomicU64::new(0);
/// (Re)starts the scheduler with the frequency chosen in the settings.
pub fn start() {
    let mine = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let minutes = db::get_settings().number("refreshMinutes").max(5.0);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs_f64(minutes * 60.0));
        if GENERATION.load(Ordering::SeqCst) != mine { return }
        refresh_all();
    });
}
