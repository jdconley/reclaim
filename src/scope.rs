//! Which folders a run may touch: everything it knows about, minus `--exclude`, and nothing outside
//! `--only`.
//!
//! Folders are compared by device and inode rather than by path text. On a case-insensitive disk,
//! or through a symlink, one folder has many spellings, and an exclusion that misses because of
//! how a path was typed would end in a deletion.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

type FolderId = (u64, u64);

fn id(path: &Path) -> Option<FolderId> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.dev(), metadata.ino()))
}

/// A set of folders, each standing for itself and everything in it.
#[derive(Debug, Default)]
pub struct Folders {
    /// Each folder, as the user wrote it.
    listed: HashMap<FolderId, PathBuf>,
    /// Every folder above a listed one, mapped to the listed one as the user wrote it.
    above: HashMap<FolderId, PathBuf>,
}

impl Folders {
    /// Fails if a folder does not exist: ignoring a typo would delete what the user meant to keep,
    /// or leave them thinking something was cleaned. `verb` is for that message.
    pub fn new(verb: &str, folders: &[PathBuf]) -> Result<Self, String> {
        let mut set = Self::default();
        for folder in folders {
            let error = |err| format!("cannot {verb} '{}': {err}", folder.display());
            let resolved = folder.canonicalize().map_err(error)?;
            let id_of_folder =
                id(&resolved).ok_or_else(|| format!("cannot {verb} '{}'", folder.display()))?;
            set.listed.insert(id_of_folder, folder.clone());

            // Also the folders above the path as written, in case it goes through a symlink:
            // deleting the folder that holds the link would take the link with it.
            let written = std::env::current_dir().map_err(error)?.join(folder);
            for ancestor in resolved
                .ancestors()
                .skip(1)
                .chain(written.ancestors().skip(1))
            {
                if let Some(ancestor) = id(ancestor) {
                    set.above.insert(ancestor, folder.clone());
                }
            }
        }
        Ok(set)
    }

    pub fn is_empty(&self) -> bool {
        self.listed.is_empty()
    }

    /// Whether `dir` itself is listed. Enough for a walk that starts from a folder that is not
    /// [covered](Self::covers) and keeps track of every match.
    pub fn lists(&self, dir: &Path) -> bool {
        !self.is_empty() && id(dir).is_some_and(|id| self.listed.contains_key(&id))
    }

    /// Whether `path` is a listed folder or anywhere inside one.
    pub fn covers(&self, path: &Path) -> bool {
        !self.covering(path).is_empty()
    }

    fn covering(&self, path: &Path) -> Vec<&Path> {
        if self.is_empty() {
            return Vec::new();
        }
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        resolved
            .ancestors()
            .filter_map(|dir| self.listed.get(&id(dir)?))
            .map(PathBuf::as_path)
            .collect()
    }

    /// The listed folder that is somewhere inside `path`, if there is one.
    pub fn inside(&self, path: &Path) -> Option<&Path> {
        if self.above.is_empty() {
            return None;
        }
        self.above.get(&id(path)?).map(PathBuf::as_path)
    }

    /// The listed folders that cover none of `paths`, in order.
    pub fn without<'a>(&self, paths: impl Iterator<Item = &'a Path>) -> Vec<&Path> {
        let used: HashSet<&Path> = paths.flat_map(|path| self.covering(path)).collect();
        let mut unused: Vec<&Path> = self.listed.values().map(PathBuf::as_path).collect();
        unused.retain(|folder| !used.contains(folder));
        unused.sort();
        unused
    }
}

/// What a run may touch.
#[derive(Debug, Default)]
pub struct Scope {
    pub excluded: Folders,
    /// When not empty, nothing outside these is touched.
    pub only: Folders,
}

impl Scope {
    pub fn new(excluded: &[PathBuf], only: &[PathBuf]) -> Result<Self, String> {
        Ok(Self {
            excluded: Folders::new("exclude", excluded)?,
            only: Folders::new("look in", only)?,
        })
    }

    pub fn covers(&self, path: &Path) -> bool {
        !self.excluded.covers(path) && (self.only.is_empty() || self.only.covers(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;

    #[test]
    fn covers_the_folder_and_what_is_in_it_but_not_its_neighbours() {
        let dir = temp_dir("exclude-covers");
        let keep = dir.path().join("keep");
        fs::create_dir_all(keep.join("a/b")).unwrap();
        // Shares a name prefix, which a comparison of path text would get wrong.
        let neighbour = dir.path().join("keep-not");
        fs::create_dir_all(&neighbour).unwrap();

        let exclusions = Folders::new("exclude", std::slice::from_ref(&keep)).unwrap();
        assert!(exclusions.covers(&keep));
        assert!(exclusions.covers(&keep.join("a/b")));
        assert!(!exclusions.covers(&neighbour));
        assert!(!exclusions.covers(dir.path()));

        assert_eq!(exclusions.inside(dir.path()), Some(keep.as_path()));
        assert_eq!(exclusions.inside(&neighbour), None);
    }

    #[test]
    fn other_spellings_of_the_same_folder_match() {
        let dir = temp_dir("exclude-spelling");
        let keep = dir.path().join("Keep");
        fs::create_dir_all(keep.join("cache")).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&keep, &link).unwrap();

        let by_link = Folders::new("exclude", &[link]).unwrap();
        assert!(by_link.covers(&keep.join("cache")));

        // Only meaningful on a case-insensitive disk, which is the default on macOS.
        let lower = dir.path().join("keep");
        if lower.exists() {
            let by_case = Folders::new("exclude", &[lower]).unwrap();
            assert!(by_case.covers(&keep.join("cache")));
        }
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let dir = temp_dir("exclude-missing");
        assert!(Folders::new("exclude", &[dir.path().join("typo")]).is_err());
        assert!(Folders::new("exclude", &[PathBuf::new()]).is_err());
    }

    #[test]
    fn only_narrows_and_exclude_wins() {
        let dir = temp_dir("scope-only");
        let [app, other] = ["app", "other"].map(|name| dir.path().join(name));
        for path in [app.join("target"), app.join("keep"), other.join("target")] {
            fs::create_dir_all(path).unwrap();
        }
        let scope = Scope::new(&[app.join("keep")], std::slice::from_ref(&app)).unwrap();
        assert!(scope.covers(&app.join("target")));
        assert!(!scope.covers(&app.join("keep")));
        assert!(!scope.covers(&other.join("target")));
        // A folder that holds the wanted one is more than was asked for.
        assert!(!scope.covers(dir.path()));
        assert!(Scope::default().covers(&other));
        assert!(Scope::new(&[], &[dir.path().join("typo")]).is_err());
    }

    #[test]
    fn names_the_folders_nothing_was_found_in() {
        let dir = temp_dir("scope-without");
        let [a, b] = ["a", "b"].map(|name| dir.path().join(name));
        for path in [a.join("target"), b.clone()] {
            fs::create_dir_all(path).unwrap();
        }
        // Nested folders both count as used.
        let only = [a.clone(), a.join("target"), b.clone()];
        let folders = Folders::new("look in", &only).unwrap();
        let found = a.join("target");
        assert_eq!(
            folders.without([found.as_path()].into_iter()),
            [b.as_path()]
        );
    }
}
