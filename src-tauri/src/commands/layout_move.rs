//! Moves a wrongly filed album to where the library layout puts it.
//!
//! The operator approves an exact plan, so planning and moving are separate:
//! `plan` only reads the disk, and `apply` moves what a plan lists. A folder
//! that already exists is never merged into or replaced.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::auto_tag_layout::LayoutFinding;
use crate::state::library_authority::{publish_without_replacement, root_for_directory};
use crate::state::library_layout::{album_folder, classify, home_dir, AlbumLayout, Home};
use crate::state::worker::WorkerStore;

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
}
