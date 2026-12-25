//! Runs the real binary against a throwaway home directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Home(PathBuf);

impl Home {
    /// A home with one clean repository, `~/src/app`, that ignores every folder named `cache`.
    fn new(label: &str) -> Self {
        let home = std::env::temp_dir().join(format!("reclaim-cli-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let app = home.join("src/app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join(".gitignore"), "cache/\n").unwrap();
        // Git reports a folder holding nothing but ignored ones as a whole, so give each a file.
        for folder in ["a", "b", "c", "d"] {
            fs::create_dir_all(app.join(folder)).unwrap();
            fs::write(app.join(folder).join("tracked"), "").unwrap();
        }
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "x",
            ],
        ] {
            let status = Command::new("git")
                .arg("-C")
                .arg(&app)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
        Self(home)
    }

    fn cache(&self, path: &str) -> PathBuf {
        let dir = self.0.join("src/app").join(path);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file"), "junk").unwrap();
        dir
    }

    fn clean(&self, excluded: &[&Path]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_reclaim"));
        command.env("HOME", &self.0);
        command.args(["clean", "--yes", "--category", "gitignored"]);
        for path in excluded {
            command.arg("--exclude").arg(path);
        }
        command.output().unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn excluded_folders_survive_a_real_clean() {
    let home = Home::new("exclude");
    let junk = home.cache("a/cache");
    let excluded = home.cache("b/cache");
    let in_excluded = home.cache("c/cache");
    let around_excluded = home.cache("d/cache");
    let part = home.cache("d/cache/keep");

    let output = home.clean(&[&excluded, in_excluded.parent().unwrap(), &part]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(!junk.exists(), "{stdout}");
    for kept in [&excluded, &in_excluded, &around_excluded, &part] {
        assert!(kept.join("file").exists(), "{kept:?}\n{stdout}");
    }
    assert!(stdout.contains("contains the excluded folder"), "{stdout}");
    // Not a terminal, so no display.
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn a_mistyped_exclusion_deletes_nothing() {
    let home = Home::new("typo");
    let junk = home.cache("cache");
    let output = home.clean(&[&home.0.join("src/ap")]);
    assert!(!output.status.success());
    assert!(junk.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot exclude"));
}
