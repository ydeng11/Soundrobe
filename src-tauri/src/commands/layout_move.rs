//! Moves a wrongly filed album to where the library layout puts it.
//!
//! The operator approves an exact plan, so planning and moving are separate:
//! `plan` only reads the disk, and `apply` moves what a plan lists. A folder
//! that already exists is never merged into or replaced.
//!
//! `album_move` plans the move the operator asks for by hand.
//!
//! `reconnect` is the other direction: the folder was renamed outside the app,
//! and only the records have to catch up.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::auto_tag_layout::LayoutFinding;
use crate::state::library_authority::{publish_without_replacement, root_for_directory};
use crate::state::library_layout::{album_folder, classify, home_dir, AlbumLayout, Home};
use crate::state::worker::{RecordedAlbum, WorkerStore};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FolderMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FolderPlan {
    pub moves: Vec<FolderMove>,
    /// The album folders that end up somewhere else, by name.
    pub albums: Vec<String>,
}

impl FolderPlan {
    /// Where `path` is once the plan has been carried out.
    pub fn destination(&self, path: &Path) -> PathBuf {
        self.moves
            .iter()
            .find_map(|step| match path.strip_prefix(&step.from).ok()? {
                inside if inside.as_os_str().is_empty() => Some(step.to.clone()),
                inside => Some(step.to.join(inside)),
            })
            .unwrap_or_else(|| path.to_path_buf())
    }
}

/// What fixing `finding` would move. Refuses a finding made about another
/// folder, and any plan whose target is taken.
pub fn plan(album: &Path, finding: &LayoutFinding) -> Result<FolderPlan, String> {
    let library = root_for_directory(album).map_err(|error| error.to_string())?;
    let outside = || format!("{} is not an album in the library", album.display());
    let AlbumLayout::Artist(current) = classify(&library, album) else {
        return Err(outside());
    };
    let plan = match finding {
        LayoutFinding::ArtistFolderMisspelt { folder, provider_artist: name }
        | LayoutFinding::AlbumArtistConflict { expected: folder, folder_rename: Some(name), .. }
            if *folder == current =>
        {
            let category = album
                .strip_prefix(&library)
                .ok()
                .and_then(|relative| relative.iter().next())
                .ok_or_else(outside)?;
            let source = library.join(category);
            let target = home_dir(&library, Home::Artist(name));
            if !matches!(classify(&library, &target.join("album")), AlbumLayout::Artist(_)) {
                return Err(format!("“{name}” cannot be used as an artist folder"));
            }
            if target == source {
                return Err("the artist folder already has this name".into());
            }
            let albums = folder_names(&source)?;
            let moves = if !target.exists() || is_same_folder(&source, &target) {
                vec![FolderMove { from: source, to: target }]
            } else {
                let target = canonical(&target)?;
                albums
                    .iter()
                    .map(|name| FolderMove { from: source.join(name), to: target.join(name) })
                    .collect()
            };
            FolderPlan { moves, albums }
        }
        LayoutFinding::CompilationInArtistFolder { folder_artist } if *folder_artist == current => {
            let source = album_folder(&library, album).ok_or_else(outside)?;
            let name = source.file_name().ok_or_else(outside)?.to_owned();
            let home = home_dir(&library, Home::Compilations);
            // The folder may be on disk as `compilations`.
            let home = if home.exists() { canonical(&home)? } else { home };
            FolderPlan {
                albums: vec![name.to_string_lossy().into_owned()],
                moves: vec![FolderMove { from: source, to: home.join(name) }],
            }
        }
        _ => return Err("there is no folder to move for this album".into()),
    };
    for step in &plan.moves {
        if step.to.symlink_metadata().is_ok() && !is_same_folder(&step.from, &step.to) {
            return Err(format!("{} already exists; nothing can be moved", step.to.display()));
        }
    }
    Ok(plan)
}

/// Why an album cannot be handed to another artist.
#[derive(Debug, PartialEq)]
pub enum AlbumMoveRefusal {
    Invalid(String),
    Taken(String),
}

/// What moving `album` to the artist folder `artist` of the same library would
/// do. Only reads the disk.
pub fn album_move(library: &Path, album: &Path, artist: &Path) -> Result<FolderPlan, AlbumMoveRefusal> {
    // How far below the library a visible folder sits.
    let depth = |folder: &Path| {
        let relative = folder.strip_prefix(library).ok()?;
        let hidden = relative.iter().any(|part| part.to_string_lossy().starts_with('.'));
        (!hidden && folder.is_dir()).then(|| relative.iter().count())
    };
    let invalid = |message: String| Err(AlbumMoveRefusal::Invalid(message));
    let (Some(2), Some(name)) = (depth(album), album.file_name()) else {
        return invalid(format!("{} is not an album in the library", album.display()));
    };
    if depth(artist) != Some(1) {
        return invalid(format!("{} is not an artist folder in the library", artist.display()));
    }
    if album.parent() == Some(artist) {
        return invalid("the album is already with this artist".into());
    }
    let to = artist.join(name);
    if to.symlink_metadata().is_ok() {
        let (artist, album) = (artist.file_name().unwrap_or_default(), name);
        return Err(AlbumMoveRefusal::Taken(format!(
            "“{}” already has “{}”; nothing was moved",
            artist.to_string_lossy(),
            album.to_string_lossy()
        )));
    }
    Ok(FolderPlan {
        albums: vec![name.to_string_lossy().into_owned()],
        moves: vec![FolderMove { from: album.to_path_buf(), to }],
    })
}

/// Move the planned folders together with the app's records of them. Either
/// everything in the plan moves or nothing does.
pub fn apply(worker: &WorkerStore, plan: &FolderPlan) -> Result<(), String> {
    let moves = plan
        .moves
        .iter()
        .map(|step| (step.from.clone(), step.to.clone()))
        .collect::<Vec<_>>();
    let mut done = Vec::new();
    let result = worker.relocate(&moves, || {
        for step in &plan.moves {
            if let Some(home) = step.to.parent() {
                fs::create_dir_all(home).map_err(|error| error.to_string())?;
            }
            publish_without_replacement(&step.from, &step.to).map_err(|error| {
                format!("{} could not be moved to {}: {error}", step.from.display(), step.to.display())
            })?;
            done.push(step);
        }
        Ok(())
    });
    let Err(mut error) = result else {
        return Ok(());
    };
    for step in done.into_iter().rev() {
        if let Err(undo) = publish_without_replacement(&step.to, &step.from) {
            error = format!("{error}; {} could not be moved back: {undo}", step.to.display());
        }
    }
    Err(error)
}

/// Follow artist folders renamed outside the app: when exactly one folder in
/// `library` holds every album recorded under a missing one, and none of those
/// albums has records there yet, the records move to it. Anything less certain
/// is left alone, so a folder that comes back finds its records. No file is
/// touched. Returns the renames that were followed.
///
/// An album that went missing while its artist folder was still there is noted
/// as deleted, and no longer has to be in the new folder. It may have been
/// moved instead, so it still counts when any folder holds an album by its
/// name, or when no other album is left to recognise the artist by.
pub fn reconnect(worker: &WorkerStore, library: &Path) -> Result<FolderPlan, String> {
    let mut recorded = HashSet::new();
    let mut artists = BTreeMap::<PathBuf, Vec<RecordedAlbum>>::new();
    for album in worker.recorded_albums()? {
        recorded.insert(album.path.clone());
        let Ok(relative) = album.path.strip_prefix(library) else { continue };
        // An album directly in the library has no artist folder to look for.
        if relative.iter().count() > 1 {
            let artist = relative.iter().take(1).collect();
            artists.entry(artist).or_default().push(album);
        }
    }
    // By exact name: on a case-insensitive disk the old spelling still opens
    // a folder whose case was changed.
    for entry in fs::read_dir(library).map_err(|error| error.to_string())? {
        let artist = entry.map_err(|error| error.to_string())?.file_name();
        let Some(albums) = artists.remove(Path::new(&artist)) else { continue };
        for album in albums {
            // An error is no proof that the album is gone.
            let Ok(exists) = album.path.try_exists() else { continue };
            if album.deleted == exists {
                worker.note_deleted(&album.path, !exists)?;
            }
        }
    }
    let mut followed = FolderPlan { moves: Vec::new(), albums: Vec::new() };
    if artists.is_empty() {
        return Ok(followed);
    }
    let homes = folder_names(library)?
        .iter()
        .map(|home| library.join(home))
        .collect::<Vec<_>>();
    for (artist, albums) in artists {
        if albums.iter().any(|album| album.running) {
            continue;
        }
        let from = library.join(artist);
        let names = albums
            .iter()
            .filter_map(|album| album.path.strip_prefix(&from).ok())
            .collect::<Vec<_>>();
        let all_deleted = albums.iter().all(|album| album.deleted);
        let required = albums
            .iter()
            .zip(&names)
            .filter(|(album, name)| {
                all_deleted || !album.deleted || homes.iter().any(|home| is_spelled(&home.join(name)))
            })
            .map(|(_, name)| name)
            .collect::<Vec<_>>();
        let mut fitting = homes
            .iter()
            .filter(|home| required.iter().all(|name| is_spelled(&home.join(name))));
        let (Some(to), None) = (fitting.next(), fitting.next()) else { continue };
        if names.iter().any(|name| recorded.contains(&to.join(name))) {
            continue;
        }
        if let Err(error) = worker.relocate(&[(from.clone(), to.clone())], || Ok(())) {
            tracing::debug!(from = %from.display(), to = %to.display(), %error, "records of a renamed folder could not follow it");
            continue;
        }
        tracing::info!(from = %from.display(), to = %to.display(), albums = names.len(), "records followed a folder renamed outside the app");
        recorded.extend(names.iter().map(|name| to.join(name)));
        followed.albums.extend(names.iter().map(|name| name.to_string_lossy().into_owned()));
        followed.moves.push(FolderMove { from, to: to.clone() });
    }
    Ok(followed)
}

/// Whether `folder` exists under exactly this name, without links on the way.
fn is_spelled(folder: &Path) -> bool {
    folder.is_dir() && folder.canonicalize().is_ok_and(|real| real == folder)
}

/// Subfolders by name, without hidden ones or links to elsewhere.
fn folder_names(folder: &Path) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().map_err(|error| error.to_string())?.is_dir() && !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Whether both names reach one folder, as they do when they differ only by
/// case on a case-insensitive disk.
fn is_same_folder(left: &Path, right: &Path) -> bool {
    matches!((left.canonicalize(), right.canonicalize()), (Ok(left), Ok(right)) if left == right)
}

fn canonical(folder: &Path) -> Result<PathBuf, String> {
    folder.canonicalize().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::worker::ReleaseMark;

    struct Library(PathBuf);

    impl Library {
        fn with(albums: &[&str]) -> Self {
            let root = std::env::temp_dir().join(format!("soundrobe-move-{}", uuid::Uuid::new_v4()));
            for album in albums {
                fs::create_dir_all(root.join("Library").join(album)).unwrap();
                fs::write(root.join("Library").join(album).join("01.flac"), album).unwrap();
            }
            let library = root.join("Library");
            fs::create_dir_all(&library).unwrap();
            crate::state::library_authority::nominate(&library, uuid::Uuid::new_v4()).unwrap();
            Self(library.canonicalize().unwrap())
        }

        fn at(&self, relative: &str) -> PathBuf {
            self.0.join(relative)
        }

        fn worker(&self) -> WorkerStore {
            let worker = WorkerStore::new_in(self.0.parent().unwrap().join("data"));
            assert!(worker.initialize());
            worker
        }

        fn names(&self, relative: &str) -> Vec<String> {
            super::folder_names(&self.at(relative)).unwrap()
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
        }
    }

    fn misspelt(folder: &str, provider_artist: &str) -> LayoutFinding {
        LayoutFinding::ArtistFolderMisspelt {
            folder: folder.into(),
            provider_artist: provider_artist.into(),
        }
    }

    fn compilation(folder_artist: &str) -> LayoutFinding {
        LayoutFinding::CompilationInArtistFolder { folder_artist: folder_artist.into() }
    }

    // Renaming the folder moves every album in it, so the operator has to see
    // all of them, and artwork beside the albums has to come along.
    #[test]
    fn a_misspelt_artist_folder_is_renamed_whole() {
        let library = Library::with(&["The killer/Hot Fuss", "The killer/Sam's Town"]);
        fs::write(library.at("The killer/artist.jpg"), "art").unwrap();
        let plan = plan(&library.at("The killer/Hot Fuss"), &misspelt("The killer", "The Killers")).unwrap();
        assert_eq!(
            plan,
            FolderPlan {
                moves: vec![FolderMove { from: library.at("The killer"), to: library.at("The Killers") }],
                albums: vec!["Hot Fuss".into(), "Sam's Town".into()],
            }
        );
        apply(&library.worker(), &plan).unwrap();
        assert_eq!(library.names(""), ["The Killers"]);
        assert!(library.at("The Killers/artist.jpg").is_file());
    }

    // On a case-insensitive disk the target "exists": it is the same folder.
    #[test]
    fn a_folder_that_differs_only_by_case_is_renamed_in_place() {
        let library = Library::with(&["the killers/Hot Fuss"]);
        let plan = plan(&library.at("the killers/Hot Fuss"), &misspelt("the killers", "The Killers")).unwrap();
        apply(&library.worker(), &plan).unwrap();
        assert_eq!(library.names(""), ["The Killers"]);
        assert!(library.at("The Killers/Hot Fuss/01.flac").is_file());
    }

    #[test]
    fn albums_join_an_artist_folder_that_is_already_right() {
        let library = Library::with(&["Killers/Hot Fuss", "Killers/Day & Age", "The Killers/Battle Born"]);
        let plan = plan(&library.at("Killers/Hot Fuss"), &misspelt("Killers", "The Killers")).unwrap();
        assert_eq!(plan.albums, ["Day & Age", "Hot Fuss"]);
        apply(&library.worker(), &plan).unwrap();
        assert_eq!(library.names("The Killers"), ["Battle Born", "Day & Age", "Hot Fuss"]);
    }

    // The tags can show the typo when the catalogue does not answer, but a
    // conflict without that evidence must not move anything.
    #[test]
    fn a_conflict_moves_the_folder_only_when_its_tags_suggest_a_name() {
        let library = Library::with(&["Kings of Leone/Youth"]);
        let conflict = |folder_rename| LayoutFinding::AlbumArtistConflict {
            expected: "Kings of Leone".into(),
            found: vec!["Kings of Leon".into()],
            folder_rename,
        };
        let album = library.at("Kings of Leone/Youth");
        assert!(plan(&album, &conflict(None)).is_err());
        let plan = plan(&album, &conflict(Some("Kings of Leon".into()))).unwrap();
        assert_eq!(plan.moves[0].to, library.at("Kings of Leon"));
    }

    // Two copies of one album are the operator's to sort out; merging them
    // would mix or lose tracks. One clash stops the whole plan.
    #[test]
    fn a_taken_place_stops_the_plan() {
        let library = Library::with(&["Killers/Hot Fuss", "Killers/Day & Age", "The Killers/Hot Fuss"]);
        let error = plan(&library.at("Killers/Day & Age"), &misspelt("Killers", "The Killers")).unwrap_err();
        assert!(error.contains("Hot Fuss") && error.contains("already exists"), "{error}");
    }

    // The folder may have been filled after the operator approved the plan.
    #[test]
    fn a_place_taken_after_planning_undoes_the_moves_already_made() {
        let library = Library::with(&["Killers/Aa", "Killers/Bb", "The Killers/Other"]);
        let worker = library.worker();
        let marked = library.at("Killers/Aa");
        worker.mark_release(&marked, ReleaseMark::Stems).unwrap();
        let plan = plan(&library.at("Killers/Aa"), &misspelt("Killers", "The Killers")).unwrap();
        fs::create_dir_all(library.at("The Killers/Bb")).unwrap();
        assert!(apply(&worker, &plan).is_err());
        assert_eq!(library.names("Killers"), ["Aa", "Bb"]);
        assert_eq!(library.names("The Killers"), ["Bb", "Other"]);
        assert_eq!(fs::read_dir(library.at("The Killers/Bb")).unwrap().count(), 0);
        assert!(worker.release_marks().unwrap().contains_key(&marked));
    }

    // Both discs belong to one album; moving one would split it.
    #[test]
    fn a_compilation_moves_with_all_its_discs() {
        let library = Library::with(&["Moby/Cafe Mix/CD1", "Moby/Cafe Mix/CD2", "Moby/Play"]);
        let plan = plan(&library.at("Moby/Cafe Mix/CD1"), &compilation("Moby")).unwrap();
        assert_eq!(plan.albums, ["Cafe Mix"]);
        apply(&library.worker(), &plan).unwrap();
        assert_eq!(library.names("Compilations/Cafe Mix"), ["CD1", "CD2"]);
        assert_eq!(library.names("Moby"), ["Play"]);
    }

    #[test]
    fn an_album_is_planned_into_another_artist_whole() {
        let library = Library::with(&["Moby/Play/CD1", "Blur/Parklife"]);
        let plan = album_move(&library.0, &library.at("Moby/Play"), &library.at("Blur")).unwrap();
        assert_eq!(
            plan,
            FolderPlan {
                moves: vec![FolderMove { from: library.at("Moby/Play"), to: library.at("Blur/Play") }],
                albums: vec!["Play".into()],
            }
        );
        apply(&library.worker(), &plan).unwrap();
        assert_eq!(library.names("Blur/Play"), ["CD1"]);
        assert!(library.names("Moby").is_empty());
    }

    // Only an album changes artist. Anything else moved this way would leave
    // the layout, and a second copy is the operator's to sort out.
    #[test]
    fn only_an_album_moves_and_only_to_a_free_place_under_another_artist() {
        let library = Library::with(&["Moby/Play/CD1", "Blur/Play", ".soundrobe-trash/day", "Moby/.hidden"]);
        fs::create_dir(library.at("Elbow")).unwrap();
        let refusal = |album: &str, artist: &str| album_move(&library.0, &library.at(album), &library.at(artist)).unwrap_err();
        for (album, artist) in [
            ("Moby", "Blur"),
            ("Moby/Play/CD1", "Elbow"),
            ("Moby/Missing", "Elbow"),
            ("Moby/.hidden", "Elbow"),
            (".soundrobe-trash/day", "Elbow"),
            ("Moby/Play", ".soundrobe-trash"),
            ("Moby/Play", ""),
            ("Moby/Play", "Blur/Play"),
            ("Moby/Play", "Missing"),
            ("Moby/Play", "Moby"),
        ] {
            assert!(matches!(refusal(album, artist), AlbumMoveRefusal::Invalid(_)), "{album} to {artist}");
        }
        assert_eq!(refusal("Moby/Play", "Blur"), AlbumMoveRefusal::Taken("“Blur” already has “Play”; nothing was moved".into()));
        fs::write(library.at("Elbow/Play"), "a file").unwrap();
        assert!(matches!(refusal("Moby/Play", "Elbow"), AlbumMoveRefusal::Taken(_)));
        let other = Library::with(&["Muse/Drones"]);
        let elsewhere = album_move(&library.0, &library.at("Moby/Play"), &other.at("Muse")).unwrap_err();
        assert!(matches!(elsewhere, AlbumMoveRefusal::Invalid(_)));
    }

    // A catalogue name can hold characters a folder cannot, or name a folder
    // the layout reads as something else.
    #[test]
    fn the_new_name_must_be_a_usable_artist_folder() {
        let library = Library::with(&["AC-DC/Live", "Christmass/Songs"]);
        let plan_of = |album: &str, finding| plan(&library.at(album), &finding);
        let slash = plan_of("AC-DC/Live", misspelt("AC-DC", "AC/DC")).unwrap();
        assert_eq!(slash.moves[0].to, library.at("AC_DC"));
        assert!(plan_of("Christmass/Songs", misspelt("Christmass", "Christmas")).is_err());
    }

    // A finding describes the folder it was made in. Applied to another one it
    // would rename the wrong artist.
    #[test]
    fn a_finding_about_another_folder_plans_nothing() {
        let library = Library::with(&["Blur/Parklife"]);
        assert!(plan(&library.at("Blur/Parklife"), &misspelt("The killer", "The Killers")).is_err());
        assert!(plan(&library.at("Blur/Parklife"), &LayoutFinding::UnplaceablePath).is_err());
    }

    /// Records for `albums`, as the app leaves them when a run needs a review.
    fn reviewed(worker: &WorkerStore, albums: &[PathBuf]) {
        worker.enqueue(albums, "manual").unwrap();
        for album in albums {
            worker.mark_finished(album, "needs_review", Some("ambiguous_edition"), None).unwrap();
        }
    }

    fn recorded(worker: &WorkerStore) -> Vec<PathBuf> {
        worker.recorded_albums().unwrap().into_iter().map(|album| album.path).collect()
    }

    // The case this exists for: the folder was renamed in Finder, so every
    // review and mark was left behind under a name that is no longer there.
    #[test]
    fn records_follow_an_artist_folder_renamed_outside_the_app() {
        let library = Library::with(&["The killer/Hot Fuss", "The killer/Sam's Town/CD1", "Blur/Parklife"]);
        let worker = library.worker();
        let (fuss, town) = (library.at("The killer/Hot Fuss"), library.at("The killer/Sam's Town/CD1"));
        reviewed(&worker, &[fuss, library.at("Blur/Parklife")]);
        worker.mark_release(&town, ReleaseMark::Stems).unwrap();
        fs::rename(library.at("The killer"), library.at("The killers")).unwrap();

        let followed = reconnect(&worker, &library.0).unwrap();
        assert_eq!(
            followed.moves,
            [FolderMove { from: library.at("The killer"), to: library.at("The killers") }]
        );
        let (fuss, town) = (library.at("The killers/Hot Fuss"), library.at("The killers/Sam's Town/CD1"));
        assert_eq!(recorded(&worker), [library.at("Blur/Parklife"), fuss, town.clone()]);
        assert!(worker.release_marks().unwrap().contains_key(&town));
        assert!(reconnect(&worker, &library.0).unwrap().moves.is_empty(), "nothing is left to follow");
    }

    // A library's baseline is recorded by path. Renaming an artist folder must
    // not make its albums look new, or they would be tagged after all.
    #[test]
    fn existing_albums_follow_an_artist_folder_renamed_outside_the_app() {
        let library = Library::with(&["The killer/Hot Fuss", "Blur/Parklife"]);
        let worker = library.worker();
        let (fuss, parklife) = (library.at("The killer/Hot Fuss"), library.at("Blur/Parklife"));
        assert!(worker.take_library_baseline(&library.0, &[fuss, parklife.clone()]).unwrap());
        fs::rename(library.at("The killer"), library.at("The killers")).unwrap();

        let followed = reconnect(&worker, &library.0).unwrap();
        assert_eq!(followed.moves.len(), 1, "the rename is followed, not read as new albums");
        assert_eq!(
            worker.existing_albums().unwrap(),
            std::collections::HashSet::from([library.at("The killers/Hot Fuss"), parklife])
        );
    }

    // On a case-insensitive disk the old name still opens the folder, but the
    // scan reports the new one and would start the album's history over.
    #[test]
    fn records_follow_a_rename_that_only_changes_case() {
        let library = Library::with(&["the killers/Hot Fuss"]);
        let worker = library.worker();
        reviewed(&worker, &[library.at("the killers/Hot Fuss")]);
        fs::rename(library.at("the killers"), library.at("The Killers")).unwrap();
        reconnect(&worker, &library.0).unwrap();
        assert_eq!(recorded(&worker), [library.at("The Killers/Hot Fuss")]);
    }

    // Albums moved into an artist folder that has others of its own.
    #[test]
    fn records_follow_albums_into_a_folder_the_app_already_knows() {
        let library = Library::with(&["Killers/Hot Fuss", "The Killers/Battle Born"]);
        let worker = library.worker();
        reviewed(&worker, &[library.at("Killers/Hot Fuss"), library.at("The Killers/Battle Born")]);
        fs::rename(library.at("Killers/Hot Fuss"), library.at("The Killers/Hot Fuss")).unwrap();
        fs::remove_dir(library.at("Killers")).unwrap();
        reconnect(&worker, &library.0).unwrap();
        assert_eq!(
            recorded(&worker),
            [library.at("The Killers/Battle Born"), library.at("The Killers/Hot Fuss")]
        );
    }

    // A wrong match would hang one artist's marks and reviews on another, so
    // anything short of certain leaves the records where they are.
    #[test]
    fn records_stay_when_the_new_home_is_not_certain() {
        for (case, before, after, known) in [
            ("an album is missing", vec!["Old/A", "Old/B"], vec!["New/A"], vec![]),
            ("two folders fit", vec!["Old/Greatest Hits"], vec!["New/Greatest Hits", "Other/Greatest Hits"], vec![]),
            ("the album has records already", vec!["Old/A"], vec!["New/A"], vec!["New/A"]),
            ("the folder is still there", vec!["Old/A"], vec!["Old/C", "New/A"], vec![]),
            ("the library is empty, as an unmounted disk is", vec!["Old/A"], vec![], vec![]),
        ] {
            let library = Library::with(&after);
            let worker = library.worker();
            let at = |albums: &[&str]| albums.iter().map(|album| library.at(album)).collect::<Vec<_>>();
            reviewed(&worker, &at(&before));
            reviewed(&worker, &at(&known));
            let records = recorded(&worker);
            assert!(reconnect(&worker, &library.0).unwrap().moves.is_empty(), "{case}");
            assert_eq!(recorded(&worker), records, "{case}");
        }
    }

    /// Delete or move `album` while the app is running, so it sees the artist
    /// folder without it.
    fn seen_without(library: &Library, worker: &WorkerStore, album: &str, moved_to: Option<&str>) {
        match moved_to {
            Some(to) => {
                fs::create_dir_all(library.at(to).parent().unwrap()).unwrap();
                fs::rename(library.at(album), library.at(to)).unwrap();
            }
            None => fs::remove_dir_all(library.at(album)).unwrap(),
        }
        assert!(reconnect(worker, &library.0).unwrap().moves.is_empty());
    }

    // Deleting a duplicate is routine. It must not cost the artist's other
    // albums their reviews and marks when the folder is renamed later.
    #[test]
    fn an_album_deleted_earlier_does_not_block_the_rename() {
        let library = Library::with(&["Old/A", "Old/B", "Old/Double"]);
        let worker = library.worker();
        let albums = ["A", "B", "Double"];
        reviewed(&worker, &albums.map(|album| library.at("Old").join(album)));
        seen_without(&library, &worker, "Old/Double", None);
        fs::rename(library.at("Old"), library.at("New")).unwrap();

        assert_eq!(reconnect(&worker, &library.0).unwrap().moves.len(), 1);
        // The deleted album's record is kept with the others, not purged.
        assert_eq!(recorded(&worker), albums.map(|album| library.at("New").join(album)));

        // It is still known to be deleted under the new name.
        fs::rename(library.at("New"), library.at("Newer")).unwrap();
        assert_eq!(reconnect(&worker, &library.0).unwrap().moves.len(), 1);
    }

    // Once the album is back it is evidence again: a folder without it is not
    // the renamed one.
    #[test]
    fn a_deleted_album_that_came_back_has_to_match_again() {
        let library = Library::with(&["Old/A", "Old/B"]);
        let worker = library.worker();
        reviewed(&worker, &[library.at("Old/A"), library.at("Old/B")]);
        seen_without(&library, &worker, "Old/B", None);
        fs::create_dir_all(library.at("Old/B")).unwrap();
        reconnect(&worker, &library.0).unwrap();
        fs::remove_dir_all(library.at("Old/B")).unwrap();
        fs::rename(library.at("Old"), library.at("New")).unwrap();
        assert!(reconnect(&worker, &library.0).unwrap().moves.is_empty());
    }

    // Moving albums out one at a time looks like deleting them until the last
    // one has left.
    #[test]
    fn albums_moved_one_at_a_time_are_not_taken_for_deleted() {
        for (case, second_home, last_seen, follows) in [
            ("all to one folder", "New/B", false, true),
            ("all to one folder, the emptied one seen", "New/B", true, true),
            ("to two folders", "Other/B", false, false),
            ("to two folders, the emptied one seen", "Other/B", true, false),
        ] {
            let library = Library::with(&["Old/A", "Old/B"]);
            let worker = library.worker();
            reviewed(&worker, &[library.at("Old/A"), library.at("Old/B")]);
            seen_without(&library, &worker, "Old/A", Some("New/A"));
            if last_seen {
                seen_without(&library, &worker, "Old/B", Some(second_home));
            } else {
                fs::create_dir_all(library.at(second_home).parent().unwrap()).unwrap();
                fs::rename(library.at("Old/B"), library.at(second_home)).unwrap();
            }
            fs::remove_dir(library.at("Old")).unwrap();
            let moves = reconnect(&worker, &library.0).unwrap().moves;
            assert_eq!(moves.len(), usize::from(follows), "{case}");
        }
    }

    // With every album deleted nothing is left to recognise the artist by, and
    // a common title elsewhere must not attract the records.
    #[test]
    fn an_artist_deleted_album_by_album_matches_no_folder() {
        for other in ["Other/Else", "Other/Greatest Hits"] {
            let library = Library::with(&["Old/A", "Old/Greatest Hits", other]);
            let worker = library.worker();
            reviewed(&worker, &[library.at("Old/A"), library.at("Old/Greatest Hits")]);
            seen_without(&library, &worker, "Old/A", None);
            seen_without(&library, &worker, "Old/Greatest Hits", None);
            fs::remove_dir(library.at("Old")).unwrap();
            assert!(reconnect(&worker, &library.0).unwrap().moves.is_empty(), "{other}");
        }
    }

    // An album that cannot be looked at is not a deleted one.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_artist_folder_has_no_deleted_albums() {
        use std::os::unix::fs::PermissionsExt;
        let library = Library::with(&["Old/A"]);
        let worker = library.worker();
        reviewed(&worker, &[library.at("Old/A")]);
        let mode = |mode| fs::set_permissions(library.at("Old"), fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        let result = reconnect(&worker, &library.0);
        mode(0o755);
        result.unwrap();
        assert!(worker.recorded_albums().unwrap().iter().all(|album| !album.deleted));
    }

    // The run writes its result under the path it took the album by.
    #[test]
    fn records_stay_while_a_run_is_working_on_the_folder() {
        let library = Library::with(&["New/A", "New/B"]);
        let worker = library.worker();
        worker.enqueue(&[library.at("Old/A"), library.at("Old/B")], "manual").unwrap();
        worker.mark_running(&library.at("Old/A"), "run").unwrap();
        assert!(reconnect(&worker, &library.0).unwrap().moves.is_empty());
        worker.mark_finished(&library.at("Old/A"), "failed", None, None).unwrap();
        assert_eq!(reconnect(&worker, &library.0).unwrap().moves.len(), 1);
    }
}
