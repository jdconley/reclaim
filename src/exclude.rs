//! Folders the user told `reclaim` to leave alone with `--exclude`.
//!
//! Folders are compared by device and inode rather than by path text. On a case-insensitive disk,
//! or through a symlink, one folder has many spellings, and an exclusion that misses because of
//! how a path was typed would end in a deletion.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

type FolderId = (u64, u64);

fn id(path: &Path) -> Option<FolderId> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.dev(), metadata.ino()))
}

#[derive(Debug, Default)]
pub struct Exclusions {
    excluded: Vec<FolderId>,
    /// Every folder above an excluded one, mapped to the excluded one as the user wrote it.
    above: HashMap<FolderId, PathBuf>,
}

impl Exclusions {
    /// Fails if a folder does not exist: ignoring a typo would delete what the user meant to keep.
    pub fn new(folders: &[PathBuf]) -> Result<Self, String> {
        let mut exclusions = Self::default();
        for folder in folders {
            let error = |err| format!("cannot exclude '{}': {err}", folder.display());
            let resolved = folder.canonicalize().map_err(error)?;
            let id_of_folder =
                id(&resolved).ok_or_else(|| format!("cannot exclude '{}'", folder.display()))?;
            exclusions.excluded.push(id_of_folder);

            // Also the folders above the path as written, in case it goes through a symlink:
            // deleting the folder that holds the link would take the link with it.
            let written = std::env::current_dir().map_err(error)?.join(folder);
            for ancestor in resolved
                .ancestors()
                .skip(1)
                .chain(written.ancestors().skip(1))
            {
                if let Some(ancestor) = id(ancestor) {
                    exclusions.above.insert(ancestor, folder.clone());
                }
            }
        }
        Ok(exclusions)
    }

    /// Whether `dir` itself is an excluded folder. Enough for a walk that starts from a folder
    /// that is not [covered](Self::covers) and stops at every match.
    pub fn is_excluded(&self, dir: &Path) -> bool {
        !self.excluded.is_empty() && id(dir).is_some_and(|id| self.excluded.contains(&id))
    }

    /// Whether `path` is an excluded folder or anywhere inside one.
    pub fn covers(&self, path: &Path) -> bool {
        if self.excluded.is_empty() {
            return false;
        }
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        resolved.ancestors().any(|dir| self.is_excluded(dir))
    }

    /// The excluded folder that deleting `path` would take along, if there is one.
    pub fn inside(&self, path: &Path) -> Option<&Path> {
        if self.above.is_empty() {
            return None;
        }
        self.above.get(&id(path)?).map(PathBuf::as_path)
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

        let exclusions = Exclusions::new(std::slice::from_ref(&keep)).unwrap();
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

        let by_link = Exclusions::new(&[link]).unwrap();
        assert!(by_link.covers(&keep.join("cache")));

        // Only meaningful on a case-insensitive disk, which is the default on macOS.
        let lower = dir.path().join("keep");
        if lower.exists() {
            let by_case = Exclusions::new(&[lower]).unwrap();
            assert!(by_case.covers(&keep.join("cache")));
        }
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let dir = temp_dir("exclude-missing");
        assert!(Exclusions::new(&[dir.path().join("typo")]).is_err());
        assert!(Exclusions::new(&[PathBuf::new()]).is_err());
    }
}
