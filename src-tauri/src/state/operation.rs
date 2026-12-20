use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    Assistant,
    Audit,
    AutoTag,
    Organizer,
    Lyrics,
    Mutation,
    /// A browser tag save. Unlike the other kinds it may run alongside
    /// [`OperationKind::AutoTag`], on an album the run is not working on.
    TagSave,
}

impl OperationKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::Audit => "audit",
            Self::AutoTag => "auto-tag",
            Self::Organizer => "organizer",
            Self::Lyrics => "lyrics",
            Self::Mutation => "mutation",
            Self::TagSave => "tag save",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationBusy {
    pub active: OperationKind,
}

impl fmt::Display for OperationBusy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "another {} operation is already running",
            self.active.label()
        )
    }
}

impl std::error::Error for OperationBusy {}

#[derive(Debug, Clone, Default)]
pub struct OperationCoordinator {
    active: Arc<Mutex<CoordinatorState>>,
}

#[derive(Debug)]
pub struct OperationGuard {
    coordinator: OperationCoordinator,
    hold: Hold,
}

/// What an [`OperationGuard`] holds.
#[derive(Debug)]
enum Hold {
    /// The single slot.
    Slot(OperationToken),
    /// The one tag save allowed beside an auto-tag run.
    BesideRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationToken(u64);

#[derive(Debug, Default)]
struct CoordinatorState {
    next_token: u64,
    active: Option<(OperationToken, OperationKind)>,
    /// A tag save is running beside an auto-tag run. It keeps the slot from
    /// being taken until it ends, even if the run has finished meanwhile.
    save_beside_run: bool,
}

impl CoordinatorState {
    fn start(&mut self, kind: OperationKind) -> Result<OperationToken, OperationBusy> {
        if let Some((_, active_kind)) = self.active {
            return Err(OperationBusy {
                active: active_kind,
            });
        }
        if self.save_beside_run {
            return Err(OperationBusy {
                active: OperationKind::TagSave,
            });
        }
        self.next_token = self.next_token.wrapping_add(1).max(1);
        let token = OperationToken(self.next_token);
        self.active = Some((token, kind));
        Ok(token)
    }
}

impl OperationCoordinator {
    fn state(&self) -> std::sync::MutexGuard<'_, CoordinatorState> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn try_start(&self, kind: OperationKind) -> Result<OperationToken, OperationBusy> {
        self.state().start(kind)
    }

    pub fn finish(&self, token: OperationToken) -> bool {
        let mut state = self.state();
        if state.active.map(|(active, _)| active) == Some(token) {
            state.active = None;
            true
        } else {
            false
        }
    }

    /// Hold the slot for `kind`. A tag save may instead run beside an
    /// auto-tag run, one at a time; [`AlbumLeases`] keeps it off the album the
    /// run is working on.
    pub fn try_acquire(&self, kind: OperationKind) -> Result<OperationGuard, OperationBusy> {
        let mut state = self.state();
        let hold = match state.active {
            Some((_, OperationKind::AutoTag))
                if kind == OperationKind::TagSave && !state.save_beside_run =>
            {
                state.save_beside_run = true;
                Hold::BesideRun
            }
            _ => Hold::Slot(state.start(kind)?),
        };
        Ok(OperationGuard {
            coordinator: self.clone(),
            hold,
        })
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        match self.hold {
            Hold::Slot(token) => {
                self.coordinator.finish(token);
            }
            Hold::BesideRun => self.coordinator.state().save_beside_run = false,
        }
    }
}

/// The albums an auto-tag run and a tag save are writing right now.
///
/// A run holds its album from its first tag read until its write and
/// checkpoint are done; a save holds the paths it writes for the length of the
/// request. They never share an album: a save refuses an album the run holds,
/// and the run waits for a save to finish. Two leases share an album when one
/// path is the other or lies under it, so a run on `Album` covers
/// `Album/CD1/01.flac`.
#[derive(Debug, Clone, Default)]
pub struct AlbumLeases(Arc<LeaseTable>);

#[derive(Debug, Default)]
struct LeaseTable {
    held: Mutex<HeldPaths>,
    released: tokio::sync::Notify,
}

#[derive(Debug, Default)]
struct HeldPaths {
    next_id: u64,
    paths: Vec<(u64, PathBuf)>,
}

/// Paths held until this is dropped.
#[derive(Debug)]
pub struct AlbumLease {
    table: Arc<LeaseTable>,
    id: u64,
}

/// A path is inside an album another lease holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlbumLeased;

impl AlbumLeases {
    /// Hold `paths`, or refuse at once if any of them shares an album with a
    /// held lease. A save calls this and never waits.
    pub fn try_lease(&self, paths: &[PathBuf]) -> Result<AlbumLease, AlbumLeased> {
        self.insert(paths.iter().map(|path| canonical(path)).collect())
    }

    /// Hold `album` once no other lease shares it. A run calls this before it
    /// reads the album, so it waits out a save rather than skipping the album.
    pub async fn wait_for(&self, album: &Path) -> AlbumLease {
        let album = canonical(album);
        loop {
            // Registered before the check, so a release between the check and
            // the wait still wakes this run.
            let mut released = std::pin::pin!(self.0.released.notified());
            released.as_mut().enable();
            if let Ok(lease) = self.insert(vec![album.clone()]) {
                return lease;
            }
            released.await;
        }
    }

    fn insert(&self, paths: Vec<PathBuf>) -> Result<AlbumLease, AlbumLeased> {
        let mut held = self
            .0
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let shares_an_album = |path: &PathBuf| {
            held.paths
                .iter()
                .any(|(_, other)| path.starts_with(other) || other.starts_with(path))
        };
        if paths.iter().any(shares_an_album) {
            return Err(AlbumLeased);
        }
        held.next_id += 1;
        let id = held.next_id;
        held.paths.extend(paths.into_iter().map(|path| (id, path)));
        Ok(AlbumLease {
            table: Arc::clone(&self.0),
            id,
        })
    }
}

/// The path as the server resolves library paths, so the same album matches
/// however a caller spelled it, including a rename's destination that does not
/// exist yet. A path the filesystem refuses to resolve is kept as given; a
/// write to it fails on the same refusal.
fn canonical(path: &Path) -> PathBuf {
    crate::state::library::canonicalize_with_missing_tail(path)
        .unwrap_or_else(|_| path.to_path_buf())
}

impl Drop for AlbumLease {
    fn drop(&mut self) {
        self.table
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .paths
            .retain(|(id, _)| *id != self.id);
        self.table.released.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn conflicting_operations_return_a_clear_busy_error() {
        let coordinator = OperationCoordinator::default();
        let guard = coordinator.try_acquire(OperationKind::AutoTag).unwrap();
        let error = coordinator
            .try_acquire(OperationKind::Assistant)
            .unwrap_err();

        assert!(error.to_string().contains("auto-tag"));
        drop(guard);
        assert!(coordinator.try_acquire(OperationKind::Mutation).is_ok());
    }

    #[tokio::test]
    async fn one_coordinator_serializes_all_mutating_operation_kinds() {
        let coordinator = OperationCoordinator::default();
        let kinds = [
            OperationKind::Assistant,
            OperationKind::Audit,
            OperationKind::AutoTag,
            OperationKind::Organizer,
            OperationKind::Lyrics,
            OperationKind::Mutation,
        ];
        let guard = coordinator.try_acquire(kinds[0]).unwrap();

        for kind in kinds.into_iter().skip(1) {
            assert!(coordinator.try_acquire(kind).is_err());
        }
        drop(guard);
        assert!(coordinator.try_acquire(OperationKind::Lyrics).is_ok());
    }

    #[test]
    fn explicit_tokens_hold_long_running_operations_until_finished() {
        let coordinator = OperationCoordinator::default();
        let token = coordinator.try_start(OperationKind::AutoTag).unwrap();

        assert!(coordinator.try_start(OperationKind::Mutation).is_err());
        assert!(coordinator.finish(token));
        assert!(!coordinator.finish(token));
        assert!(coordinator.try_start(OperationKind::Mutation).is_ok());
    }

    /// A directory removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("soundrobe-lease-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // A save during a run is what keeps the browser usable for the hours a
    // run lasts; anything else still waits for the run, as before.
    #[test]
    fn only_a_tag_save_runs_beside_auto_tagging_and_one_at_a_time() {
        let coordinator = OperationCoordinator::default();
        let run = coordinator.try_start(OperationKind::AutoTag).unwrap();

        let save = coordinator.try_acquire(OperationKind::TagSave).unwrap();
        assert!(coordinator.try_acquire(OperationKind::TagSave).is_err());
        assert!(coordinator.try_acquire(OperationKind::Mutation).is_err());
        drop(save);
        assert!(coordinator.try_acquire(OperationKind::TagSave).is_ok());

        // A save that outlives the run keeps the next operation out until it
        // is done, so it never overlaps an organizer or an audit.
        let save = coordinator.try_acquire(OperationKind::TagSave).unwrap();
        assert!(coordinator.finish(run));
        assert!(coordinator.try_start(OperationKind::Organizer).is_err());
        assert!(coordinator.try_start(OperationKind::AutoTag).is_err());
        drop(save);
        assert!(coordinator.try_start(OperationKind::Organizer).is_ok());
    }

    #[test]
    fn a_tag_save_waits_for_every_operation_but_auto_tagging() {
        let coordinator = OperationCoordinator::default();
        for kind in [
            OperationKind::Assistant,
            OperationKind::Audit,
            OperationKind::Organizer,
            OperationKind::Lyrics,
            OperationKind::Mutation,
            OperationKind::TagSave,
        ] {
            let active = coordinator.try_acquire(kind).unwrap();
            assert!(coordinator.try_acquire(OperationKind::TagSave).is_err());
            drop(active);
        }
        // With nothing running a save holds the slot, so no run starts under it.
        let save = coordinator.try_acquire(OperationKind::TagSave).unwrap();
        assert!(coordinator.try_start(OperationKind::AutoTag).is_err());
        drop(save);
    }

    #[test]
    fn a_lease_covers_its_album_and_everything_under_it() {
        let root = Scratch::new();
        let album = root.path().join("Album");
        std::fs::create_dir_all(album.join("CD1")).unwrap();
        std::fs::create_dir_all(root.path().join("Album 2")).unwrap();
        let leases = AlbumLeases::default();
        let run = leases.try_lease(std::slice::from_ref(&album)).unwrap();

        assert_eq!(
            leases.try_lease(&[album.join("CD1/01.flac")]).unwrap_err(),
            AlbumLeased
        );
        assert!(leases
            .try_lease(std::slice::from_ref(&root.path().to_path_buf()))
            .is_err());
        // A neighbour whose name only starts the same is another album.
        assert!(leases
            .try_lease(&[root.path().join("Album 2/01.flac")])
            .is_ok());
        drop(run);
        assert!(leases.try_lease(&[album.join("CD1/01.flac")]).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_lease_matches_an_album_however_its_path_is_spelled() {
        let root = Scratch::new();
        let album = root.path().join("Album");
        std::fs::create_dir_all(&album).unwrap();
        let link = root.path().join("Linked");
        std::os::unix::fs::symlink(&album, &link).unwrap();
        let leases = AlbumLeases::default();
        let _run = leases.try_lease(&[link]).unwrap();

        assert!(leases
            .try_lease(&[album.canonicalize().unwrap().join("01.flac")])
            .is_err());
    }

    #[tokio::test]
    async fn a_run_waits_for_a_save_on_its_album_instead_of_skipping_it() {
        let root = Scratch::new();
        let album = root.path().join("Album");
        std::fs::create_dir_all(&album).unwrap();
        let leases = AlbumLeases::default();
        let save = leases.try_lease(&[album.join("01.flac")]).unwrap();

        let waiting = tokio::spawn({
            let leases = leases.clone();
            let album = album.clone();
            async move { leases.wait_for(&album).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !waiting.is_finished(),
            "the run must not take an album a save holds"
        );

        drop(save);
        let run = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("the run takes the album once the save is done")
            .unwrap();
        assert!(leases.try_lease(&[album.join("01.flac")]).is_err());
        drop(run);
    }
}
