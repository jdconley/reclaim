//! Xcode tooling caches: none of these live inside a git repository, so like
//! [`super::caches`] they skip the git-ignore check entirely.
//!
//! The iOS DeviceSupport and CoreSimulator heuristics here ("keep the N most recently touched
//! entries") are the same thresholds that were confirmed safe by hand, more than once, over the
//! course of this project. iOS DeviceSupport symbol caches are transparently re-downloaded by
//! Xcode. Simulator devices are not caches: deleting one also deletes the apps and data on it, and
//! it has to be created again by hand, so the reason shown to the user says so.

use super::{Detection, Detector, Scan};
use crate::json;
use crate::model::{Candidate, Removal};
use crate::process::{self, DEFAULT_TIMEOUT};
use crate::safety::RepoContext;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

/// How many of the most recently touched iOS DeviceSupport entries to always keep.
const KEEP_DEVICE_SUPPORT: usize = 5;
/// How long a Shutdown simulator must have been untouched before it's considered stale.
const STALE_SIMULATOR_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub struct XcodeDetector;

impl Detector for XcodeDetector {
    fn name(&self) -> &'static str {
        "xcode"
    }

    fn description(&self) -> &'static str {
        "Xcode DerivedData, old iOS DeviceSupport symbol caches beyond the most recent few, and Simulator devices that have been Shutdown and untouched for over a week."
    }

    fn detect(&self, scan: &Scan) -> Vec<Detection> {
        let home = scan.home;
        let mut detections = Vec::new();
        detections.extend(derived_data(home));
        detections.extend(device_support(home));
        detections.extend(stale_simulators(home));
        detections
    }
}

fn derived_data(home: &Path) -> Vec<Detection> {
    let path = home.join("Library/Developer/Xcode/DerivedData");
    if !path.exists() {
        return Vec::new();
    }
    vec![Detection {
        candidate: Candidate::new(
            path,
            "xcode",
            "Xcode build output; fully rebuilt on next build",
        ),
        context: RepoContext::NoRepo,
    }]
}

fn device_support(home: &Path) -> Vec<Detection> {
    let dir = home.join("Library/Developer/Xcode/iOS DeviceSupport");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut by_mtime: Vec<(std::path::PathBuf, SystemTime)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((path, modified))
        })
        .collect();
    // Most recently modified first, so the entries to keep are a simple prefix.
    by_mtime.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));

    by_mtime
        .into_iter()
        .skip(KEEP_DEVICE_SUPPORT)
        .map(|(path, _)| Detection {
            candidate: Candidate::new(
                path,
                "xcode",
                format!(
                    "iOS DeviceSupport symbol cache beyond the {KEEP_DEVICE_SUPPORT} most recently used; Xcode re-downloads it from a connected device on demand"
                ),
            ),
            context: RepoContext::NoRepo,
        })
        .collect()
}

fn stale_simulators(home: &Path) -> Vec<Detection> {
    let mut cmd = Command::new("xcrun");
    cmd.args(["simctl", "list", "devices", "-j"]);
    let Ok(output) = process::run_with_timeout(cmd, DEFAULT_TIMEOUT) else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(value) = json::parse(&String::from_utf8_lossy(&output.stdout)) else {
        return Vec::new();
    };
    let Some(by_runtime) = value.get("devices").and_then(|v| v.as_object()) else {
        return Vec::new();
    };

    let devices_dir = home.join("Library/Developer/CoreSimulator/Devices");
    let now = SystemTime::now();
    let mut detections = Vec::new();

    for devices in by_runtime.values() {
        let Some(list) = devices.as_array() else {
            continue;
        };
        for device in list {
            let state = device.get("state").and_then(|v| v.as_str()).unwrap_or("");
            if state != "Shutdown" {
                continue;
            }
            let Some(udid) = device.get("udid").and_then(|v| v.as_str()) else {
                continue;
            };
            let device_dir = devices_dir.join(udid);
            let plist = device_dir.join("device.plist");
            let age_source = std::fs::metadata(&plist)
                .or_else(|_| std::fs::metadata(&device_dir))
                .ok()
                .and_then(|m| m.modified().ok());
            let Some(modified) = age_source else {
                continue;
            };
            let Ok(age) = now.duration_since(modified) else {
                continue;
            };
            if age < STALE_SIMULATOR_AGE {
                continue;
            }
            if !device_dir.exists() {
                continue;
            }
            let name = device.get("name").and_then(|v| v.as_str()).unwrap_or(udid);
            let days = age.as_secs() / (24 * 60 * 60);
            let mut candidate = Candidate::new(
                device_dir,
                "xcode",
                format!(
                    "Simulator \"{name}\", Shutdown and untouched for {days} days; removes the device along with its installed apps and their data"
                ),
            );
            candidate.removal = Removal::Simulator(udid.to_string());
            detections.push(Detection {
                candidate,
                context: RepoContext::NoRepo,
            });
        }
    }

    detections
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;
    use std::fs;
    use std::time::UNIX_EPOCH;

    #[test]
    fn derived_data_reported_when_present() {
        let home = temp_dir("xcode-dd");
        fs::create_dir_all(home.path().join("Library/Developer/Xcode/DerivedData")).unwrap();

        let detections = derived_data(home.path());
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].candidate.category, "xcode");
    }

    #[test]
    fn derived_data_absent_is_empty() {
        let home = temp_dir("xcode-dd-absent");
        assert!(derived_data(home.path()).is_empty());
    }

    #[test]
    fn device_support_keeps_most_recent_n_and_proposes_the_rest() {
        let home = temp_dir("xcode-device-support");
        let dir = home
            .path()
            .join("Library/Developer/Xcode/iOS DeviceSupport");
        fs::create_dir_all(&dir).unwrap();

        // Create more than KEEP_DEVICE_SUPPORT entries with distinct, controllable mtimes.
        let total = KEEP_DEVICE_SUPPORT + 3;
        for i in 0..total {
            let entry = dir.join(format!("device-{i}"));
            fs::create_dir_all(&entry).unwrap();
            let mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i as u64);
            set_mtime(&entry, mtime).expect("failed to set mtime for test fixture");
        }

        let detections = device_support(home.path());
        assert_eq!(detections.len(), total - KEEP_DEVICE_SUPPORT);
        // The three oldest (i = 0, 1, 2) should be the ones proposed for removal.
        let mut proposed: Vec<String> = detections
            .iter()
            .map(|d| {
                d.candidate
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        proposed.sort();
        assert_eq!(proposed, vec!["device-0", "device-1", "device-2"]);
    }

    /// Set a path's modification time without any external crate, using
    /// `std::fs::File::set_modified`.
    fn set_mtime(path: &Path, time: SystemTime) -> std::io::Result<()> {
        let file = fs::File::open(path)?;
        file.set_modified(time)
    }
}
