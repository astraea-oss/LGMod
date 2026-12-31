//! Where Linux systems and version managers keep Java.
use std::{collections::BTreeSet, env, fs, path::PathBuf};

use super::{JavaRuntime, Source, inspect};

/// Entries examined in one directory; a real one holds a handful.
const DIRECTORY_LIMIT: usize = 512;

#[derive(Clone, Debug, Default)]
pub struct ScanLocations {
    /// Directories whose children are Java homes.
    pub collections: Vec<PathBuf>,
    /// Java homes, such as `JAVA_HOME`.
    pub homes: Vec<PathBuf>,
    /// Directories that may contain `java` itself, such as those in `PATH`.
    pub programs: Vec<PathBuf>,
}

impl ScanLocations {
    pub fn of_this_system() -> Self {
        let mut collections: Vec<PathBuf> = [
            "/usr/lib/jvm",
            "/usr/lib64/jvm",
            "/usr/lib32/jvm",
            "/usr/java",
            "/opt",
            "/opt/java",
        ]
        .map(PathBuf::from)
        .into();
        if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
            for name in [
                ".sdkman/candidates/java",
                ".jdks",
                ".gradle/jdks",
                ".asdf/installs/java",
                ".local/share/mise/installs/java",
            ] {
                collections.push(home.join(name));
            }
        }
        if let Some(sdkman) = env::var_os("SDKMAN_CANDIDATES_DIR") {
            collections.push(PathBuf::from(sdkman).join("java"));
        }
        Self {
            collections,
            homes: env::var_os("JAVA_HOME")
                .map(PathBuf::from)
                .into_iter()
                .collect(),
            programs: env::var_os("PATH")
                .map(|path| env::split_paths(&path).collect())
                .unwrap_or_default(),
        }
    }
}

/// Every usable runtime once, however many links lead to it. Anything that
/// cannot be read or understood is skipped.
pub(super) fn system(locations: &ScanLocations) -> Vec<JavaRuntime> {
    let mut candidates = Vec::new();
    let homes = locations
        .collections
        .iter()
        .filter_map(|directory| fs::read_dir(directory).ok())
        .flat_map(|entries| {
            entries
                .take(DIRECTORY_LIMIT)
                .flatten()
                .map(|entry| entry.path())
        })
        .chain(locations.homes.iter().cloned());
    for home in homes.filter(|home| home.is_absolute()) {
        candidates.extend(
            [home.join("bin/java"), home.join("jre/bin/java")]
                .into_iter()
                .find(|path| path.is_file()),
        );
    }
    // A relative PATH entry depends on the working directory.
    candidates.extend(
        locations
            .programs
            .iter()
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join("java")),
    );
    candidates
        .iter()
        .filter_map(|path| path.canonicalize().ok())
        .collect::<BTreeSet<_>>()
        .iter()
        // Nobody chose these, and a game started with one gets the account.
        .filter(|path| inspect::private_to_user(path))
        .filter_map(|path| inspect::executable_runtime(path, Source::System).ok())
        .collect()
}
