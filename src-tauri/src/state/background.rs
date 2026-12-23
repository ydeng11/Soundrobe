//! Background-tagging settings, schedule evaluation, and run history.
//!
//! The reference product runs its scraping in the background on a crontab and
//! keeps a record of what ran. The desktop app needs the same without an
//! external scheduler, so this module owns two things:
//!
//! 1. The persisted settings — whether background tagging is on, the crontab
//!    that drives it, which directories it covers, and whether it should also
//!    react to newly added files.
//! 2. The run history — what actually ran, when, and how it ended.
//!
//! Times are evaluated in the user's local wall clock, because "00:00 daily"
//! in a schedule means local midnight, not UTC midnight. The schedule itself
//! is parsed by [`super::cron`]; this module never invents a matching rule.
//!
//! Each run also carries a bounded ledger of what it did per release. The
//! reference product gets that from one database row per file; without a
//! database the run history is the durable place for it, and the bounded part
//! is what keeps "which release failed, and why" answerable after a restart
//! without letting a library-sized run grow the settings file.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime, PrimitiveDateTime};

use super::cron::CronSchedule;
use super::notices::{StateFile, StateNotice};

/// `~/.soundrobe/background-tagging.json`.
pub const SETTINGS_FILE: &str = "background-tagging.json";

/// Recent runs are kept for the Monitoring view; older ones are dropped.
const MAX_RUNS: usize = 50;

/// Per-release rows kept for one run. A run over a large library covers far
/// more releases than an operator will read, so the ledger keeps the ones that
/// need attention ahead of the rest and says that it dropped some.
const MAX_RUN_ITEMS: usize = 200;

pub(crate) const INTERRUPTED_RUN_MESSAGE: &str =
    "Interrupted by service restart; pending work will resume";

fn default_schedule() -> String {
    "0 0 * * *".to_string()
}

/// What started a background run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunTrigger {
    /// The crontab came due while the app was running.
    Schedule,
    /// An operator pressed "tag now".
    Manual,
    /// A watched directory gained a new file.
    Watch,
}

/// How a background run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
    /// Due, but deliberately not started (another operation held the lock).
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundSettings {
    pub enabled: bool,
    pub schedule: String,
    /// Album roots covered by scheduled and watched runs.
    pub directories: Vec<String>,
    /// Tag files that appear in a covered directory while the app is running.
    pub watch_enabled: bool,
    /// Only tag albums whose core tags (title/artist/album) are incomplete.
    pub skip_unchanged: bool,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            // On by default because the server already swept mounted libraries
            // for untagged releases at startup before this was configurable.
            // Defaulting to off here would silently delete that behaviour; the
            // schedule below is what makes it predictable.
            enabled: true,
            schedule: default_schedule(),
            directories: Vec::new(),
            watch_enabled: false,
            skip_unchanged: true,
        }
    }
}

/// How a release stands after the last survey or run that touched it.
///
/// One vocabulary for both the live survey map and the durable run ledger, so a
/// release cannot be described two ways depending on which surface read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseHealth {
    /// Core tags, an album artist and a provider id are present.
    Healthy,
    /// Surveyed and incomplete; a run would pick it up.
    NeedsTagging,
    /// Every core tag is present, but no catalogue release confirms them; a
    /// run would look it up again.
    Unverified,
    /// Every core tag is present and the operator accepted them after review;
    /// no catalogue release lists it, so a run leaves it alone.
    Unlisted,
    /// The tags could not be read.
    Unreadable,
    /// A run holds it right now.
    Tagging,
    /// A run read it but found no authoritative match.
    NeedsReview,
    /// A run failed on it.
    Failed,
    /// The operator marked it as having no catalogue release to match.
    Marked,
    /// In the library before Soundrobe first served it; automatic runs leave
    /// it alone.
    Existing,
}

impl ReleaseHealth {
    /// Whether attempting the release again is worth an operator's click.
    ///
    /// A healthy release is deliberately excluded: a retry that included it
    /// would re-tag the whole library instead of the part that failed.
    pub fn is_retryable(self) -> bool {
        !matches!(
            self,
            Self::Healthy | Self::Unlisted | Self::Tagging | Self::Marked | Self::Existing
        )
    }
}

/// One release's outcome in a run, in the same vocabulary as the survey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<serde_json::Value>,
    pub path: String,
    pub status: ReleaseHealth,
    /// The reason code for a review, or the error for a failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Which source supplied the tags, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFileCoverage {
    pub files_considered: u64,
    pub files_written: u64,
    pub folders_with_writes: u64,
    pub provider_verified_core_tracks: Option<u64>,
    pub album_verified_tracks: Option<u64>,
    pub edition_verified_tracks: Option<u64>,
}

/// Summarize before bounding the ledger. Older or incomplete evidence stays unknown.
pub(crate) fn run_file_coverage(items: &[ReleaseOutcome]) -> Option<RunFileCoverage> {
    if items.is_empty() {
        return None;
    }
    let mut total = RunFileCoverage {
        provider_verified_core_tracks: Some(0),
        album_verified_tracks: Some(0),
        edition_verified_tracks: Some(0),
        ..RunFileCoverage::default()
    };
    for item in items {
        let row = item
            .evidence
            .as_ref()?
            .get("diagnostics")?
            .as_array()?
            .iter()
            .rev()
            .find(|row| row["stage"] == "coverage")?;
        total.files_considered += row["localFiles"].as_u64()?;
        let written = row["writtenFiles"].as_u64()?;
        total.files_written += written;
        total.folders_with_writes += u64::from(written > 0);
        total.provider_verified_core_tracks = total
            .provider_verified_core_tracks
            .zip(row["providerVerifiedCoreTracks"].as_u64())
            .map(|(total, value)| total + value);
        total.album_verified_tracks = total
            .album_verified_tracks
            .zip(row["providerVerifiedAlbumTracks"].as_u64())
            .map(|(total, value)| total + value);
        total.edition_verified_tracks = total
            .edition_verified_tracks
            .zip(row["providerVerifiedEditionTracks"].as_u64())
            .map(|(total, value)| total + value);
    }
    Some(total)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundRun {
    pub id: String,
    pub trigger: RunTrigger,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: RunStatus,
    pub tagged: u64,
    pub failed: u64,
    pub message: String,
    /// The task registry id, so Monitoring can follow live progress.
    pub task_id: Option<String>,
    /// Per-release outcomes, oldest first. Empty for a run that covered
    /// nothing, and for history written before the ledger existed.
    #[serde(default)]
    pub items: Vec<ReleaseOutcome>,
    /// Whether `items` is a subset of what the run actually covered.
    #[serde(default)]
    pub items_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_coverage: Option<RunFileCoverage>,
}

impl BackgroundRun {
    /// This run with its items' evidence left out, which is what a status
    /// read lists: evidence across a history reaches tens of megabytes.
    pub fn summary(&self) -> BackgroundRun {
        BackgroundRun {
            id: self.id.clone(),
            trigger: self.trigger,
            started_at: self.started_at.clone(),
            finished_at: self.finished_at.clone(),
            status: self.status,
            tagged: self.tagged,
            failed: self.failed,
            message: self.message.clone(),
            task_id: self.task_id.clone(),
            items: self
                .items
                .iter()
                .map(|item| ReleaseOutcome {
                    evidence: None,
                    path: item.path.clone(),
                    status: item.status,
                    reason: item.reason.clone(),
                    authority: item.authority.clone(),
                })
                .collect(),
            items_truncated: self.items_truncated,
            file_coverage: self.file_coverage.clone(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    settings: BackgroundSettings,
    #[serde(default)]
    runs: Vec<BackgroundRun>,
}

#[derive(Debug, Default)]
struct Inner {
    settings: BackgroundSettings,
    /// Newest first.
    runs: Vec<BackgroundRun>,
    /// The last schedule slot this process already evaluated, so a slot fires
    /// once even though the scheduler polls repeatedly.
    last_evaluated: Option<PrimitiveDateTime>,
    counter: u64,
}

/// Shared, cloneable background-tagging state.
#[derive(Debug, Clone)]
pub struct BackgroundState {
    path: PathBuf,
    /// Why the file could not be read at startup. While set, nothing saves
    /// over it, so the next start can read it again.
    held: Option<crate::infra::fs::HeldFile>,
    inner: Arc<Mutex<Inner>>,
}

impl BackgroundState {
    /// Load from `data_dir`, falling back to defaults on a missing file. One
    /// that does not parse is moved aside to `background-tagging.corrupt-<time>`;
    /// one that cannot be read is left in place and not saved over. Neither is
    /// ever replaced, and either starts with background tagging off: it may
    /// have been turned off, and on it sweeps every library.
    pub fn init_in(data_dir: &Path) -> Self {
        let path = data_dir.join(SETTINGS_FILE);
        let (persisted, held) = match crate::infra::fs::load_state::<Persisted>(&path) {
            Ok(persisted) => (persisted.unwrap_or_default(), None),
            Err(unusable) => {
                tracing::error!(
                    "background-tagging settings at {} cannot be used: {unusable}; background tagging is off",
                    path.display()
                );
                let held = match unusable {
                    crate::infra::fs::Unusable::Held(held) => Some(held),
                    crate::infra::fs::Unusable::SetAside { .. } => None,
                };
                let off = Persisted {
                    settings: BackgroundSettings {
                        enabled: false,
                        ..BackgroundSettings::default()
                    },
                    runs: Vec::new(),
                };
                (off, held)
            }
        };

        let mut runs = persisted.runs;
        runs.truncate(MAX_RUNS);

        Self {
            path,
            held,
            inner: Arc::new(Mutex::new(Inner {
                settings: persisted.settings,
                runs,
                ..Inner::default()
            })),
        }
    }

    /// What the user must know when the settings file was reset or is held.
    pub fn notice(&self) -> Option<StateNotice> {
        StateNotice::of(StateFile::BackgroundTagging, &self.path, self.held.as_ref())
    }

    pub fn settings(&self) -> BackgroundSettings {
        self.lock().settings.clone()
    }

    /// Persist new settings. An unparseable crontab is rejected *before*
    /// anything is written, so the stored schedule is always runnable.
    pub fn set_settings(&self, settings: BackgroundSettings) -> Result<(), String> {
        CronSchedule::parse(&settings.schedule).map_err(|error| error.to_string())?;
        // Saved before it takes effect, as runs are, so a refused save
        // changes nothing.
        let mut inner = self.lock();
        self.persist_values(&settings, &inner.runs)?;
        inner.settings = settings;
        Ok(())
    }

    /// Newest first.
    pub fn runs(&self) -> Vec<BackgroundRun> {
        self.lock().runs.clone()
    }

    /// The evidence `run_id` kept inline for `path`: `None` when there is no
    /// such run, `Some(None)` when the run kept none for that release.
    pub fn item_evidence(&self, run_id: &str, path: &str) -> Option<Option<serde_json::Value>> {
        let inner = self.lock();
        let run = inner.runs.iter().find(|run| run.id == run_id)?;
        Some(run.items.iter().find(|item| item.path == path).and_then(|item| item.evidence.clone()))
    }

    /// Every run as `BackgroundRun::summary` gives it.
    pub fn run_summaries(&self) -> Vec<BackgroundRun> {
        self.lock().runs.iter().map(BackgroundRun::summary).collect()
    }

    /// Record the coverage of a finished run recorded before coverage was
    /// stored. Kept in memory; the history file gains it with its next write.
    pub fn backfill_file_coverage(&self, run_id: &str, coverage: RunFileCoverage) {
        let mut inner = self.lock();
        if let Some(run) = inner
            .runs
            .iter_mut()
            .find(|run| run.id == run_id && run.file_coverage.is_none())
        {
            run.file_coverage = Some(coverage);
        }
    }

    /// Record a run that is starting now and return its record.
    pub fn record_run(&self, trigger: RunTrigger, task_id: Option<String>) -> BackgroundRun {
        self.record_run_checked(trigger, task_id)
            .unwrap_or_else(|error| panic!("background run could not be persisted: {error}"))
    }

    pub fn record_run_checked(
        &self,
        trigger: RunTrigger,
        task_id: Option<String>,
    ) -> Result<BackgroundRun, String> {
        let mut inner = self.lock();
        let counter = inner.counter + 1;
        let run = BackgroundRun {
            id: format!("bg-run-{counter}-{}", unix_seconds()),
            trigger,
            started_at: timestamp(local_now()),
            finished_at: None,
            status: RunStatus::Running,
            tagged: 0,
            failed: 0,
            message: String::new(),
            task_id,
            items: Vec::new(),
            items_truncated: false,
            file_coverage: None,
        };
        let mut runs = inner.runs.clone();
        runs.insert(0, run.clone());
        runs.truncate(MAX_RUNS);
        self.persist_values(&inner.settings, &runs)?;
        inner.counter = counter;
        inner.runs = runs;
        Ok(run)
    }

    /// Close out a run. Unknown ids and already-finished runs are ignored so a
    /// late task completion cannot rewrite history.
    pub fn finish_run(
        &self,
        run_id: &str,
        status: RunStatus,
        tagged: u64,
        failed: u64,
        message: impl Into<String>,
        items: Vec<ReleaseOutcome>,
    ) {
        if let Err(error) = self.finish_run_checked(run_id, status, tagged, failed, message, items)
        {
            tracing::error!(%error, %run_id, "background run completion could not be persisted");
        }
    }

    pub fn finish_run_checked(
        &self,
        run_id: &str,
        status: RunStatus,
        tagged: u64,
        failed: u64,
        message: impl Into<String>,
        items: Vec<ReleaseOutcome>,
    ) -> Result<(), String> {
        let file_coverage = run_file_coverage(&items);
        let (items, items_truncated) = bound_items(items);
        let message = message.into();
        let mut inner = self.lock();
        let mut runs = inner.runs.clone();
        let Some(run) = runs.iter_mut().find(|run| run.id == run_id) else {
            return Ok(());
        };
        if run.status != RunStatus::Running {
            return Ok(());
        }
        run.status = status;
        run.tagged = tagged;
        run.failed = failed;
        run.message = message;
        run.finished_at = Some(timestamp(local_now()));
        run.items = items;
        run.items_truncated = items_truncated;
        run.file_coverage = file_coverage;
        self.persist_values(&inner.settings, &runs)?;
        inner.runs = runs;
        Ok(())
    }

    pub fn recover_interrupted_runs(&self) -> Result<usize, String> {
        let mut inner = self.lock();
        let mut runs = inner.runs.clone();
        let mut recovered = 0;
        for run in &mut runs {
            if run.status == RunStatus::Running {
                run.status = RunStatus::Failed;
                run.failed = run.failed.max(1);
                run.message = INTERRUPTED_RUN_MESSAGE.to_string();
                run.finished_at = Some(timestamp(local_now()));
                recovered += 1;
            }
        }
        if recovered > 0 {
            self.persist_values(&inner.settings, &runs)?;
            inner.runs = runs;
        }
        Ok(recovered)
    }

    /// The next slot strictly after the last one already evaluated.
    ///
    /// Returns `None` unless the schedule is enabled *and* `now` has reached
    /// that slot. Reporting a slot also retires it, so an enabled schedule
    /// fires once per occurrence rather than on every poll — including when
    /// the caller decides not to run, which is why there is no separate
    /// "consume" step.
    pub fn due(&self, now: PrimitiveDateTime) -> Option<PrimitiveDateTime> {
        let mut inner = self.lock();
        if !inner.settings.enabled {
            return None;
        }
        let schedule = CronSchedule::parse(&inner.settings.schedule).ok()?;
        let current = truncate_minute(now);
        // On the first poll look one minute back, so a slot that came due just
        // before the first poll is still seen instead of silently skipped.
        let anchor = inner
            .last_evaluated
            .unwrap_or(current - Duration::minutes(1));
        let candidate = schedule.next_after(anchor)?;

        if candidate > current {
            return None;
        }
        inner.last_evaluated = Some(candidate);
        Some(candidate)
    }

    /// The next slot after `now`, without consuming anything. Used by the UI.
    /// A slot that is already due reports the one after it, because the due
    /// slot is either running or about to start.
    pub fn peek_next(&self, now: PrimitiveDateTime) -> Option<PrimitiveDateTime> {
        let inner = self.lock();
        if !inner.settings.enabled {
            return None;
        }
        let schedule = CronSchedule::parse(&inner.settings.schedule).ok()?;
        let current = truncate_minute(now);
        let anchor = inner
            .last_evaluated
            .unwrap_or(current - Duration::minutes(1));
        let candidate = schedule.next_after(anchor)?;
        if candidate > current {
            Some(candidate)
        } else {
            schedule.next_after(current)
        }
    }

    fn persist_values(
        &self,
        settings: &BackgroundSettings,
        runs: &[BackgroundRun],
    ) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&Persisted {
            settings: settings.clone(),
            runs: runs.to_vec(),
        })
        .map_err(|error| error.to_string())?;
        if let Some(held) = &self.held {
            return Err(format!(
                "background-tagging settings at {} could not be read when the server started ({}); they are left as they are and not saved over until it restarts",
                self.path.display(),
                held.reason
            ));
        }
        // Replaced in one step so a crash mid-write cannot truncate settings.
        crate::infra::fs::replace_file(&self.path, text.as_bytes(), 0o666)
            .map_err(|error| error.to_string())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| {
            tracing::error!("background-tagging state mutex was poisoned; recovering");
            poisoned.into_inner()
        })
    }
}

/// Cap a run's ledger, keeping what an operator has to act on.
///
/// Successes are already counted by the run totals, so when a run covered more
/// releases than the ledger stores it is the failures and the reviews whose
/// path and reason must survive. The stable partition keeps each group in
/// encounter order, so the result is the same on every run.
fn bound_items(mut items: Vec<ReleaseOutcome>) -> (Vec<ReleaseOutcome>, bool) {
    if items.len() <= MAX_RUN_ITEMS {
        return (items, false);
    }
    items.sort_by_key(|item| !item.status.is_retryable());
    items.truncate(MAX_RUN_ITEMS);
    (items, true)
}

/// Local wall-clock now, falling back to UTC when the offset is unavailable.
pub fn local_now() -> OffsetDateTime {
    OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc())
}

/// The wall-clock reading of an instant, which is what a crontab matches.
pub fn wall_clock(instant: OffsetDateTime) -> PrimitiveDateTime {
    PrimitiveDateTime::new(instant.date(), instant.time())
}

/// Drop seconds so a slot is compared at minute granularity, the way cron does.
fn truncate_minute(instant: PrimitiveDateTime) -> PrimitiveDateTime {
    PrimitiveDateTime::new(
        instant.date(),
        time::Time::from_hms(instant.hour(), instant.minute(), 0).unwrap_or(instant.time()),
    )
}

fn timestamp(instant: OffsetDateTime) -> String {
    instant
        .format(&Rfc3339)
        .unwrap_or_else(|_| String::from("unknown"))
}

fn unix_seconds() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use time::{Date, Month, Time};

    fn dir(tag: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("soundrobe-background-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn dt(day: u8, hour: u8, minute: u8) -> PrimitiveDateTime {
        PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::September, day).unwrap(),
            Time::from_hms(hour, minute, 0).unwrap(),
        )
    }

    #[test]
    fn defaults_preserve_the_pre_existing_startup_sweep() {
        let data = dir("defaults");
        let state = BackgroundState::init_in(&data);
        let settings = state.settings();
        // Background tagging used to run unconditionally at startup; the
        // default must keep that available rather than silently disable it.
        assert!(settings.enabled);
        assert_eq!(settings.schedule, "0 0 * * *");
        assert!(settings.directories.is_empty());
        assert!(!settings.watch_enabled, "watching new files is opt-in");
        assert!(state.runs().is_empty());

        state
            .set_settings(BackgroundSettings {
                enabled: true,
                schedule: "*/30 * * * *".to_string(),
                directories: vec!["/music".to_string()],
                watch_enabled: true,
                skip_unchanged: false,
            })
            .unwrap();

        let reloaded = BackgroundState::init_in(&data);
        assert_eq!(reloaded.settings(), state.settings());
        assert!(reloaded.settings().enabled);
        assert_eq!(reloaded.settings().directories, vec!["/music".to_string()]);
    }

    #[test]
    fn failed_run_persistence_does_not_leave_a_running_history_entry() {
        let data = dir("failed-record-run");
        let mut state = BackgroundState::init_in(&data);
        state.path = data.clone();

        assert!(state
            .record_run_checked(RunTrigger::Manual, Some("task-1".to_string()))
            .is_err());
        assert!(state.runs().is_empty());
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn failed_completion_persistence_keeps_the_run_retryable() {
        let data = dir("failed-finish-run");
        let mut state = BackgroundState::init_in(&data);
        let run = state.record_run(RunTrigger::Manual, Some("task-1".to_string()));
        state.path = data.clone();

        assert!(state
            .finish_run_checked(&run.id, RunStatus::Completed, 1, 0, "done", Vec::new(),)
            .is_err());
        assert_eq!(state.runs()[0].status, RunStatus::Running);

        state.path = data.join(SETTINGS_FILE);
        state
            .finish_run_checked(&run.id, RunStatus::Completed, 1, 0, "done", Vec::new())
            .unwrap();
        assert_eq!(state.runs()[0].status, RunStatus::Completed);
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn failed_interruption_recovery_persistence_keeps_the_run_running() {
        let data = dir("failed-recover-run");
        let mut state = BackgroundState::init_in(&data);
        state.record_run(RunTrigger::Schedule, Some("task-1".to_string()));
        state.path = data.clone();

        assert!(state.recover_interrupted_runs().is_err());
        assert_eq!(state.runs()[0].status, RunStatus::Running);
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn an_invalid_schedule_is_rejected_without_overwriting_the_stored_one() {
        let data = dir("invalid");
        let state = BackgroundState::init_in(&data);
        state
            .set_settings(BackgroundSettings {
                enabled: true,
                schedule: "*/5 * * * *".to_string(),
                ..BackgroundSettings::default()
            })
            .unwrap();

        let error = state
            .set_settings(BackgroundSettings {
                enabled: true,
                schedule: "not a cron".to_string(),
                ..BackgroundSettings::default()
            })
            .expect_err("an unparseable schedule must not be saved");
        assert!(error.contains("5 fields"), "unexpected message: {error}");
        assert_eq!(state.settings().schedule, "*/5 * * * *");
        assert_eq!(
            BackgroundState::init_in(&data).settings().schedule,
            "*/5 * * * *"
        );
    }

    #[test]
    fn a_disabled_schedule_never_becomes_due() {
        let state = BackgroundState::init_in(&dir("disabled"));
        state
            .set_settings(BackgroundSettings {
                enabled: false,
                schedule: "*/1 * * * *".to_string(),
                ..BackgroundSettings::default()
            })
            .unwrap();
        assert_eq!(state.due(dt(18, 13, 45)), None);
        assert_eq!(state.peek_next(dt(18, 13, 45)), None);
    }

    #[test]
    fn an_enabled_schedule_fires_once_per_slot() {
        let state = BackgroundState::init_in(&dir("due"));
        state
            .set_settings(BackgroundSettings {
                enabled: true,
                schedule: "0 0 * * *".to_string(),
                ..BackgroundSettings::default()
            })
            .unwrap();

        // A poll inside the 00:00 minute reports that slot.
        assert_eq!(state.due(dt(19, 0, 0)), Some(dt(19, 0, 0)));
        // The same slot must not fire again...
        assert_eq!(state.due(dt(19, 0, 0)), None);
        assert_eq!(state.due(dt(19, 23, 59)), None);
        // ...but the next day does.
        assert_eq!(state.due(dt(20, 0, 0)), Some(dt(20, 0, 0)));
    }

    #[test]
    fn a_slot_that_a_delayed_poll_missed_still_fires_late() {
        // Celery Beat-style behaviour: a delayed poll catches up instead of
        // dropping the occurrence, but only one slot at a time.
        let state = BackgroundState::init_in(&dir("catchup"));
        state
            .set_settings(BackgroundSettings {
                enabled: true,
                schedule: "*/5 * * * *".to_string(),
                ..BackgroundSettings::default()
            })
            .unwrap();

        assert_eq!(state.due(dt(18, 13, 45)), Some(dt(18, 13, 45)));
        // The poll that should have run at 13:50 arrives at 13:52.
        assert_eq!(state.due(dt(18, 13, 52)), Some(dt(18, 13, 50)));
        // Only the one missed slot fires; 13:55 is still in the future.
        assert_eq!(state.due(dt(18, 13, 52)), None);
        assert_eq!(state.due(dt(18, 13, 55)), Some(dt(18, 13, 55)));
    }

    #[test]
    fn a_poll_before_the_first_slot_waits() {
        let state = BackgroundState::init_in(&dir("wait"));
        state
            .set_settings(BackgroundSettings {
                enabled: true,
                schedule: "0 3 * * *".to_string(),
                ..BackgroundSettings::default()
            })
            .unwrap();
        assert_eq!(state.due(dt(18, 13, 45)), None);
        assert_eq!(state.peek_next(dt(18, 13, 45)), Some(dt(19, 3, 0)));
        // Peeking must not consume the slot.
        assert_eq!(state.peek_next(dt(18, 13, 45)), Some(dt(19, 3, 0)));
    }

    #[test]
    fn runs_are_recorded_newest_first_and_closed_once() {
        let data = dir("runs");
        let state = BackgroundState::init_in(&data);
        let first = state.record_run(RunTrigger::Schedule, Some("auto-tag-1".to_string()));
        let second = state.record_run(RunTrigger::Manual, None);

        let runs = state.runs();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].id, second.id, "newest run comes first");
        assert_eq!(runs[0].status, RunStatus::Running);
        assert_eq!(runs[1].id, first.id);

        state.finish_run(
            &first.id,
            RunStatus::Completed,
            4,
            1,
            "tagged 4",
            Vec::new(),
        );

        let runs = state.runs();
        let closed = runs.iter().find(|run| run.id == first.id).unwrap();
        assert_eq!(closed.status, RunStatus::Completed);
        assert_eq!(closed.tagged, 4);
        assert_eq!(closed.failed, 1);
        assert_eq!(closed.message, "tagged 4");
        assert!(closed.finished_at.is_some());
        assert!(runs[0].finished_at.is_none(), "the running run stays open");

        // A late completion must not rewrite history, and history survives reload.
        state.finish_run(&first.id, RunStatus::Failed, 0, 0, "late", Vec::new());
        assert_eq!(
            state
                .runs()
                .iter()
                .find(|run| run.id == first.id)
                .unwrap()
                .status,
            RunStatus::Completed
        );
        state.finish_run(
            "missing-run",
            RunStatus::Failed,
            0,
            0,
            "unknown",
            Vec::new(),
        );
        let reloaded = BackgroundState::init_in(&data);
        assert_eq!(reloaded.runs().len(), 2);
        assert_eq!(reloaded.runs()[0].id, second.id);
    }

    #[test]
    fn interrupted_runs_are_failed_and_persisted_on_restart() {
        let data = dir("interrupted");
        let state = BackgroundState::init_in(&data);
        let run = state.record_run(RunTrigger::Watch, Some("task-1".to_string()));
        drop(state);

        let reopened = BackgroundState::init_in(&data);
        assert_eq!(reopened.recover_interrupted_runs().unwrap(), 1);
        let recovered = reopened
            .runs()
            .into_iter()
            .find(|candidate| candidate.id == run.id)
            .unwrap();
        assert_eq!(recovered.status, RunStatus::Failed);
        assert!(recovered.finished_at.is_some());
        assert!(recovered.message.contains("service restart"));

        let reloaded = BackgroundState::init_in(&data);
        assert_eq!(reloaded.runs()[0].status, RunStatus::Failed);
    }

    #[test]
    fn a_run_records_which_release_each_outcome_came_from() {
        // The reference product answers "which file failed, and why" from a row
        // per file. Without a database the run history has to hold it, and it
        // has to survive a restart - that durability is the whole point.
        let data = dir("ledger");
        let state = BackgroundState::init_in(&data);
        let run = state.record_run(
            RunTrigger::Manual,
            Some("background-auto-tag-1".to_string()),
        );
        state.finish_run(
            &run.id,
            RunStatus::Completed,
            1,
            1,
            "Tagged 1, 1 failed",
            vec![
                ReleaseOutcome {
                    evidence: None,
                    path: "/music/Album A".to_string(),
                    status: ReleaseHealth::Healthy,
                    reason: None,
                    authority: Some("discogs".to_string()),
                },
                ReleaseOutcome {
                    evidence: None,
                    path: "/music/Album B".to_string(),
                    status: ReleaseHealth::Failed,
                    reason: Some("permission denied".to_string()),
                    authority: None,
                },
            ],
        );

        let reloaded = BackgroundState::init_in(&data);
        let run = &reloaded.runs()[0];
        assert_eq!(run.items.len(), 2);
        assert_eq!(run.items[0].path, "/music/Album A");
        assert_eq!(run.items[0].status, ReleaseHealth::Healthy);
        assert_eq!(run.items[0].authority.as_deref(), Some("discogs"));
        assert_eq!(run.items[1].status, ReleaseHealth::Failed);
        assert_eq!(run.items[1].reason.as_deref(), Some("permission denied"));
        assert!(!run.items_truncated);
    }

    #[test]
    fn a_large_run_keeps_the_releases_that_need_attention() {
        let state = BackgroundState::init_in(&dir("bounded-items"));
        let run = state.record_run(RunTrigger::Schedule, None);
        let mut items = (0..MAX_RUN_ITEMS)
            .map(|index| ReleaseOutcome {
                evidence: None,
                path: format!("/music/ok-{index}"),
                status: ReleaseHealth::Healthy,
                reason: None,
                authority: None,
            })
            .collect::<Vec<_>>();
        items.push(ReleaseOutcome {
            evidence: None,
            path: "/music/broken".to_string(),
            status: ReleaseHealth::Failed,
            reason: Some("boom".to_string()),
            authority: None,
        });
        state.finish_run(
            &run.id,
            RunStatus::Failed,
            MAX_RUN_ITEMS as u64,
            1,
            "one failed",
            items,
        );

        let stored = &state.runs()[0];
        assert_eq!(stored.items.len(), MAX_RUN_ITEMS);
        assert!(stored.items_truncated);
        // The failure is the row an operator has to act on, so it is what
        // survives the cap; the dropped rows are successes, which the run
        // totals already account for.
        assert_eq!(stored.items[0].path, "/music/broken");
        assert!(
            !stored.items.iter().any(|item| item.path == "/music/ok-199"),
            "the ledger must drop successes, not failures"
        );
    }

    #[test]
    fn run_history_written_before_the_ledger_still_loads() {
        // An existing install has run history and no `items`. Failing to read it
        // would silently discard the operator's history on upgrade.
        let data = dir("legacy-runs");
        fs::write(
            data.join(SETTINGS_FILE),
            r#"{"settings":{"enabled":true,"schedule":"0 0 * * *","directories":[],"watchEnabled":false,"skipUnchanged":true},"runs":[{"id":"bg-run-1-0","trigger":"manual","startedAt":"2026-09-19T00:00:00Z","finishedAt":"2026-09-19T00:01:00Z","status":"completed","tagged":2,"failed":0,"message":"Tagged 2","taskId":null}]}"#,
        )
        .unwrap();

        let state = BackgroundState::init_in(&data);
        assert_eq!(state.runs().len(), 1);
        assert!(state.runs()[0].items.is_empty());
        assert!(!state.runs()[0].items_truncated);
    }

    #[test]
    fn only_outcomes_worth_repeating_are_retryable() {
        // A retry that included healthy releases would re-tag the whole library
        // instead of the part that failed.
        assert!(ReleaseHealth::Failed.is_retryable());
        assert!(ReleaseHealth::Unreadable.is_retryable());
        assert!(ReleaseHealth::NeedsReview.is_retryable());
        assert!(ReleaseHealth::NeedsTagging.is_retryable());
        assert!(!ReleaseHealth::Healthy.is_retryable());
        assert!(!ReleaseHealth::Tagging.is_retryable());
        // Complete tags no catalogue confirms are still worth a lookup; an
        // album the operator accepted without a catalogue is finished.
        assert!(ReleaseHealth::Unverified.is_retryable());
        assert!(!ReleaseHealth::Unlisted.is_retryable());
    }

    #[test]
    fn history_is_bounded() {
        let state = BackgroundState::init_in(&dir("bounded"));
        for _ in 0..(MAX_RUNS + 5) {
            state.record_run(RunTrigger::Watch, None);
        }
        assert_eq!(state.runs().len(), MAX_RUNS);
    }

    /// Settings that cannot be used may have turned background tagging off.
    /// Starting it anyway would sweep every library and write tags the
    /// operator did not ask for, so it starts off.
    #[test]
    fn a_corrupt_settings_file_falls_back_to_defaults_with_background_tagging_off() {
        let data = dir("corrupt");
        fs::write(data.join(SETTINGS_FILE), "{ not json").unwrap();
        let state = BackgroundState::init_in(&data);
        assert_eq!(
            state.settings(),
            BackgroundSettings {
                enabled: false,
                ..BackgroundSettings::default()
            }
        );
        assert!(state.runs().is_empty());
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn every_five_minutes() -> BackgroundSettings {
        BackgroundSettings {
            enabled: false,
            schedule: "*/5 * * * *".to_string(),
            ..BackgroundSettings::default()
        }
    }

    /// A file that cannot be read or parsed may still hold the operator's
    /// schedule and history. It is kept beside the file the next save
    /// writes, never overwritten.
    #[test]
    fn a_settings_file_that_cannot_be_read_is_set_aside_not_overwritten() {
        for (tag, original) in [
            ("aside-json", b"{ not json".as_slice()),
            (
                "aside-utf8",
                b"{\"settings\":{\"schedule\":\"\xff\"}}".as_slice(),
            ),
        ] {
            let data = dir(tag);
            fs::write(data.join(SETTINGS_FILE), original).unwrap();

            BackgroundState::init_in(&data)
                .set_settings(every_five_minutes())
                .unwrap();

            assert_eq!(
                BackgroundState::init_in(&data).settings(),
                every_five_minutes()
            );
            let aside: Vec<_> = names(&data)
                .into_iter()
                .filter(|name| name.starts_with("background-tagging.corrupt-"))
                .collect();
            assert_eq!(aside.len(), 1, "{tag}: {:?}", names(&data));
            assert_eq!(fs::read(data.join(&aside[0])).unwrap(), original, "{tag}");
        }
    }

    /// A read that fails, as a network volume can at startup, says nothing
    /// about the file. It stays where it is, so the next start reads it
    /// again, and nothing saves over it while this process runs.
    #[cfg(unix)]
    #[test]
    fn a_settings_file_that_cannot_be_read_is_left_in_place_and_never_saved_over() {
        use std::os::unix::fs::PermissionsExt;
        let data = dir("held");
        let path = data.join(SETTINGS_FILE);
        let original = serde_json::to_string(&Persisted {
            settings: every_five_minutes(),
            ..Persisted::default()
        })
        .unwrap();
        fs::write(&path, &original).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o200)).unwrap();

        let state = BackgroundState::init_in(&data);
        let saved = state.set_settings(BackgroundSettings::default());
        let recorded = state.record_run_checked(RunTrigger::Manual, None);
        let notice = serde_json::to_value(state.notice()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        assert!(saved.is_err(), "{saved:?}");
        assert!(recorded.is_err(), "{recorded:?}");
        assert_eq!(notice["file"], "background-tagging", "{notice}");
        assert_eq!(notice["problem"], "held", "{notice}");
        assert_eq!(notice["reason"], "permission denied", "{notice}");
        // A refused save leaves background tagging off, as it started.
        assert!(!state.settings().enabled);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(names(&data), [SETTINGS_FILE]);
    }

    /// A reset turned background tagging off and dropped the run history. A
    /// server restarts on its own, so the notice must outlive the start that
    /// did it, and end once the old file is repaired or removed.
    #[test]
    fn a_reset_settings_file_is_a_notice_across_restarts_until_the_old_file_is_gone() {
        let data = dir("reset-notice");
        assert_eq!(BackgroundState::init_in(&data).notice(), None);
        fs::write(data.join(SETTINGS_FILE), "{\"settings\": \"private\"").unwrap();

        let state = BackgroundState::init_in(&data);
        let notice = serde_json::to_value(state.notice()).unwrap();
        state.set_settings(every_five_minutes()).unwrap();
        let restarted = serde_json::to_value(BackgroundState::init_in(&data).notice()).unwrap();

        assert_eq!(notice["file"], "background-tagging", "{notice}");
        assert_eq!(notice["problem"], "set-aside", "{notice}");
        assert_eq!(restarted, notice);
        let aside = PathBuf::from(notice["movedTo"].as_str().unwrap());
        assert_eq!(aside.parent(), Some(data.as_path()));
        assert!(!notice.to_string().contains("private"), "{notice}");
        fs::remove_file(aside).unwrap();
        assert_eq!(state.notice(), None);
    }

    /// The desktop app and a server can share one data folder. Saves from
    /// both must each land whole, not trip over one shared temporary file.
    #[test]
    fn two_writers_sharing_the_data_folder_each_save_whole() {
        let data = dir("two-writers");
        let writers: Vec<_> = (0..2)
            .map(|_| {
                let state = BackgroundState::init_in(&data);
                std::thread::spawn(move || {
                    (0..200)
                        .filter_map(|_| state.set_settings(every_five_minutes()).err())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for writer in writers {
            assert_eq!(writer.join().unwrap(), Vec::<String>::new());
        }
        assert_eq!(
            BackgroundState::init_in(&data).settings(),
            every_five_minutes()
        );
        assert_eq!(names(&data), [SETTINGS_FILE]);
    }

    /// A save that fails reports the error and leaves no temporary file in
    /// the data folder.
    #[test]
    fn a_save_that_fails_leaves_no_temporary_file() {
        let data = dir("failed-save");
        let state = BackgroundState::init_in(&data);
        fs::create_dir(data.join(SETTINGS_FILE)).unwrap();

        assert!(state.set_settings(every_five_minutes()).is_err());
        assert_eq!(names(&data), [SETTINGS_FILE]);
    }

    /// A settings file kept elsewhere and linked into the data folder stays
    /// a link, and the file it points to keeps its permissions.
    #[cfg(unix)]
    #[test]
    fn a_save_through_a_linked_settings_file_keeps_the_link_and_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let data = dir("linked");
        let elsewhere = dir("linked-target");
        let target = elsewhere.join("background.json");
        fs::write(
            &target,
            serde_json::to_string(&Persisted::default()).unwrap(),
        )
        .unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let link = data.join(SETTINGS_FILE);
        std::os::unix::fs::symlink(&target, &link).unwrap();

        BackgroundState::init_in(&data)
            .set_settings(every_five_minutes())
            .unwrap();

        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let saved: Persisted = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(saved.settings, every_five_minutes());
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
            0o640
        );
        assert_eq!(names(&elsewhere), ["background.json"]);
    }

    #[test]
    fn a_reported_slot_does_not_repeat_even_when_the_run_never_starts() {
        let state = BackgroundState::init_in(&dir("skipped"));
        state
            .set_settings(BackgroundSettings {
                enabled: true,
                schedule: "*/5 * * * *".to_string(),
                ..BackgroundSettings::default()
            })
            .unwrap();

        // Reporting retires the slot, so a caller that declines to run (say,
        // another operation holds the lock) cannot get it reported twice.
        let slot = state.due(dt(18, 13, 45)).unwrap();
        assert_eq!(slot, dt(18, 13, 45));
        assert_eq!(state.due(dt(18, 13, 45)), None);
        assert_eq!(state.peek_next(dt(18, 13, 45)), Some(dt(18, 13, 50)));
    }
    #[test]
    fn file_coverage_survives_truncated_items_without_inventing_old_evidence() {
        let item: ReleaseOutcome = serde_json::from_value(serde_json::json!({"path":"/partial","status":"needs_review","reasonCode":"partial_collection","evidence":{"diagnostics":[{"stage":"coverage","localFiles":3,"writtenFiles":2,"providerVerifiedCoreTracks":2,"providerVerifiedAlbumTracks":0,"providerVerifiedEditionTracks":0,"fieldCoverage":{"album":0,"editionId":0}}]}})).unwrap();
        let coverage = run_file_coverage(std::slice::from_ref(&item)).unwrap();
        assert_eq!(coverage.files_considered, 3);
        assert_eq!(coverage.files_written, 2);
        assert_eq!(coverage.folders_with_writes, 1);
        assert_eq!(coverage.edition_verified_tracks, Some(0));
        assert_eq!(coverage.provider_verified_core_tracks, Some(2));
        let mut legacy = item.clone();
        legacy.evidence = None;
        assert!(run_file_coverage(&[legacy]).is_none());
        let root = dir("file-coverage");
        let state = BackgroundState::init_in(&root);
        let run = state.record_run(RunTrigger::Manual, None);
        state
            .finish_run_checked(
                &run.id,
                RunStatus::Completed,
                0,
                0,
                "partial",
                vec![item; MAX_RUN_ITEMS + 1],
            )
            .unwrap();
        let saved = state.runs().remove(0);
        assert!(saved.items_truncated);
        assert_eq!(
            saved.file_coverage.unwrap().files_written,
            2 * (MAX_RUN_ITEMS as u64 + 1)
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
