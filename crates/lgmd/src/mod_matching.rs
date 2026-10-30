//! Offline suggestions for "this archive is a newer version of an installed mod".
//! Nothing here changes the registry or contacts Nexus: the user confirms every
//! match, and a separate import always remains available.
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    Possible,
    Likely,
    Certain,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Possible => "possible",
            Self::Likely => "likely",
            Self::Certain => "certain",
        }
    }
}

/// An installed mod's active version, as far as matching is concerned.
#[derive(Clone, Debug, Default)]
pub struct Installed {
    pub mod_id: String,
    pub name: String,
    pub version: String,
    pub nexus_mod_id: u64,
    pub original_filename: String,
    /// Lower-case game destinations of the active version.
    pub destinations: HashSet<String>,
    /// Upload time of the newer file found by the last update check.
    pub update_uploaded_at: Option<u64>,
    pub update_version: String,
    pub created_at: i64,
}

/// What is being matched: an archive about to be imported, or another mod.
pub struct Subject<'a> {
    pub name: &'a str,
    pub file_name: &'a str,
    pub nexus_mod_id: u64,
    pub destinations: &'a HashSet<String>,
    pub exclude_mod_id: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub mod_id: String,
    pub mod_name: String,
    pub version: String,
    pub confidence: Confidence,
    pub reasons: Vec<String>,
    pub shared_files: u32,
    pub added_files: u32,
    pub removed_files: u32,
    /// Orders matches of equal confidence: page, then name, then files.
    pub strength: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DuplicatePair {
    /// The newer mod, which would become a version of `target`.
    pub source_mod_id: String,
    pub target: Match,
}

/// Parts of a Nexus download name. Two formats are in use:
/// `<name>-<modId>-<version>-<uploadTime>` (dots in the version become dashes)
/// and `<name> <modId> <version> <YYYY-MM-DD>T<HH-MM>Z <token>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NexusFileName {
    pub name: String,
    pub mod_id: u64,
    pub version: String,
    pub uploaded_at: u64,
    /// The spaced format records the upload time to the minute only.
    pub minute_precision: bool,
}

impl NexusFileName {
    fn uploaded_at(&self, seconds: u64) -> bool {
        if self.minute_precision {
            seconds / 60 == self.uploaded_at / 60
        } else {
            seconds == self.uploaded_at
        }
    }
}

fn file_stem(file_name: &str) -> &str {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let stem = base
        .rsplit_once('.')
        .filter(|(_, extension)| {
            ["zip", "7z", "rar"].contains(&extension.to_ascii_lowercase().as_str())
        })
        .map_or(base, |(stem, _)| stem);
    // Browsers append " (1)" to repeated downloads.
    match stem.trim_end().strip_suffix(')') {
        Some(rest) => match rest.rsplit_once(" (") {
            Some((head, digits)) if digits.chars().all(|c| c.is_ascii_digit()) => head,
            _ => stem,
        },
        None => stem,
    }
}

fn mod_id_part(value: &str, expected: Option<u64>) -> Option<u64> {
    if value.is_empty() || value.len() > 9 || !value.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let parsed: u64 = value.parse().ok()?;
    (parsed != 0 && expected.is_none_or(|expected| expected == parsed)).then_some(parsed)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `YYYY-MM-DDTHH-MMZ` as Unix seconds.
fn parse_minute(value: &str) -> Option<u64> {
    let (date, time) = value.strip_suffix('Z')?.split_once('T')?;
    let date: Vec<i64> = date
        .split('-')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let time: Vec<i64> = time
        .split('-')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let ([year, month, day], [hour, minute]) = (date.as_slice(), time.as_slice()) else {
        return None;
    };
    if !(1..=12).contains(month) || !(1..=31).contains(day) || *hour > 23 || *minute > 59 {
        return None;
    }
    let seconds = days_from_civil(*year, *month, *day) * 86_400 + hour * 3600 + minute * 60;
    u64::try_from(seconds).ok()
}

fn parse_dashed(stem: &str, mod_id: Option<u64>) -> Option<NexusFileName> {
    let parts: Vec<&str> = stem.split('-').collect();
    if parts.len() < 4 {
        return None;
    }
    let uploaded = parts[parts.len() - 1];
    if !(9..=11).contains(&uploaded.len()) || !uploaded.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let uploaded_at = uploaded.parse().ok()?;
    (1..parts.len() - 2).find_map(|index| {
        let parsed = mod_id_part(parts[index], mod_id)?;
        let version = &parts[index + 1..parts.len() - 1];
        if version
            .iter()
            .any(|part| part.is_empty() || part.len() > 12 || part.contains(' '))
        {
            return None;
        }
        let name = parts[..index].join("-").trim().to_owned();
        (!name.is_empty()).then(|| NexusFileName {
            name,
            mod_id: parsed,
            version: version.join("."),
            uploaded_at,
            minute_precision: false,
        })
    })
}

fn parse_spaced(stem: &str, mod_id: Option<u64>) -> Option<NexusFileName> {
    let parts: Vec<&str> = stem.split(' ').filter(|part| !part.is_empty()).collect();
    let [name @ .., id, version, uploaded, token] = parts.as_slice() else {
        return None;
    };
    if name.is_empty()
        || !(4..=16).contains(&token.len())
        || !token.chars().all(|c| c.is_ascii_alphanumeric())
        || version.len() > 24
    {
        return None;
    }
    Some(NexusFileName {
        mod_id: mod_id_part(id, mod_id)?,
        uploaded_at: parse_minute(uploaded)?,
        name: name.join(" "),
        version: (*version).to_owned(),
        minute_precision: true,
    })
}

/// Parses a Nexus download name. With `mod_id`, only that ID is accepted, which
/// removes the ambiguity of names or versions that contain bare numbers.
pub fn parse_nexus_filename(file_name: &str, mod_id: Option<u64>) -> Option<NexusFileName> {
    let stem = file_stem(file_name);
    parse_dashed(stem, mod_id).or_else(|| parse_spaced(stem, mod_id))
}

/// A display-only version label read from a Nexus download name.
pub fn filename_version(file_name: &str, mod_id: u64) -> String {
    parse_nexus_filename(file_name, (mod_id != 0).then_some(mod_id))
        .map(|parsed| parsed.version)
        .unwrap_or_default()
}

fn name_tokens(name: &str) -> BTreeSet<String> {
    const IGNORED: &[&str] = &[
        "v", "ver", "version", "the", "and", "for", "of", "mod", "by",
    ];
    let name = parse_nexus_filename(name, None).map_or_else(|| name.to_owned(), |p| p.name);
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.len() > 1 && !IGNORED.contains(token))
        .filter(|token| !token.chars().all(|c| c.is_ascii_digit()))
        .filter(|token| !(token.starts_with('v') && token[1..].chars().all(|c| c.is_ascii_digit())))
        .map(str::to_owned)
        .collect()
}

fn jaccard<T: Ord>(left: &BTreeSet<T>, right: &BTreeSet<T>) -> f64 {
    let union = left.union(right).count();
    if union == 0 {
        return 0.0;
    }
    left.intersection(right).count() as f64 / union as f64
}

fn name_similarity(subject: &Subject<'_>, installed: &Installed) -> f64 {
    let subject_names = [name_tokens(subject.name), name_tokens(subject.file_name)];
    let installed_names = [
        name_tokens(&installed.name),
        name_tokens(&installed.original_filename),
    ];
    subject_names
        .iter()
        .flat_map(|left| installed_names.iter().map(move |right| (left, right)))
        .filter(|(left, right)| !left.is_empty() && !right.is_empty())
        .map(|(left, right)| jaccard(left, right))
        .fold(0.0, f64::max)
}

/// The installed mod's Nexus page: confirmed, else read from its download name.
fn page_of(installed: &Installed) -> (u64, Option<NexusFileName>) {
    if installed.nexus_mod_id != 0 {
        let file = parse_nexus_filename(&installed.original_filename, Some(installed.nexus_mod_id));
        return (installed.nexus_mod_id, file);
    }
    let file = parse_nexus_filename(&installed.original_filename, None);
    (file.as_ref().map_or(0, |file| file.mod_id), file)
}

fn score(subject: &Subject<'_>, installed: &Installed, same_page: usize) -> Option<Match> {
    let (page, installed_file) = page_of(installed);
    let subject_file = (page != 0)
        .then(|| parse_nexus_filename(subject.file_name, Some(page)))
        .flatten();
    let same_nexus = page != 0 && (subject.nexus_mod_id == page || subject_file.is_some());
    // Different files from one page, such as "X" and "X - GS", are variants or
    // add-ons rather than versions of each other.
    let different_file = same_nexus
        && match (&subject_file, &installed_file) {
            (Some(subject), Some(installed)) => {
                name_tokens(&subject.name) != name_tokens(&installed.name)
            }
            _ => false,
        };
    let found_update = same_nexus
        && subject_file.as_ref().is_some_and(|file| {
            installed
                .update_uploaded_at
                .is_some_and(|expected| file.uploaded_at(expected))
        });
    let shared = subject
        .destinations
        .intersection(&installed.destinations)
        .count();
    let union = subject.destinations.union(&installed.destinations).count();
    let overlap = if union == 0 {
        0.0
    } else {
        shared as f64 / union as f64
    };
    let names = name_similarity(subject, installed);

    let mut reasons = Vec::new();
    if found_update {
        reasons.push(format!(
            "Matches the update found by Check updates{}",
            if installed.update_version.is_empty() {
                String::new()
            } else {
                format!(" ({})", installed.update_version)
            }
        ));
    }
    if same_nexus {
        reasons.push(format!("Same Nexus mod page (mod {page})"));
    }
    if different_file && !found_update {
        reasons.push("A different file from that page: it may be a variant or add-on".to_owned());
    }
    if shared > 0 {
        reasons.push(format!(
            "{shared} of {} game files are the same paths",
            subject.destinations.len().max(installed.destinations.len())
        ));
    }
    if names >= 0.5 {
        reasons.push("Similar name".to_owned());
    }
    let same_file = same_nexus && subject_file.is_some() && installed_file.is_some();
    let confidence = if found_update {
        Confidence::Certain
    } else if different_file {
        Confidence::Possible
    } else if (same_nexus && (same_file || shared > 0 || names >= 0.5 || same_page == 1))
        // Alternative replacers for one file overlap fully; require more files.
        || (overlap >= 0.6 && shared >= 2)
        || (overlap >= 0.3 && names >= 0.5)
    {
        Confidence::Likely
    } else if same_nexus || overlap >= 0.3 || names >= 0.6 {
        Confidence::Possible
    } else {
        return None;
    };
    if same_nexus && !different_file && shared == 0 && !found_update {
        reasons
            .push("No shared files: this may be an optional add-on from the same page".to_owned());
    }
    Some(Match {
        mod_id: installed.mod_id.clone(),
        mod_name: installed.name.clone(),
        version: installed.version.clone(),
        confidence,
        reasons,
        shared_files: shared as u32,
        added_files: subject
            .destinations
            .difference(&installed.destinations)
            .count() as u32,
        removed_files: installed
            .destinations
            .difference(subject.destinations)
            .count() as u32,
        strength: u32::from(same_nexus && !different_file) * 4
            + u32::from(names >= 0.5) * 2
            + u32::from(shared > 0),
    })
}

fn page_counts(installed: &[Installed]) -> HashMap<u64, usize> {
    let mut counts = HashMap::new();
    for page in installed
        .iter()
        .map(|item| page_of(item).0)
        .filter(|page| *page != 0)
    {
        *counts.entry(page).or_default() += 1;
    }
    counts
}

/// Installed mods that `subject` may be a newer version of, best first.
pub fn find_matches(subject: &Subject<'_>, installed: &[Installed]) -> Vec<Match> {
    let pages = page_counts(installed);
    let mut matches: Vec<_> = installed
        .iter()
        .filter(|item| subject.exclude_mod_id != Some(item.mod_id.as_str()))
        .filter_map(|item| {
            let same_page = pages.get(&page_of(item).0).copied().unwrap_or(0);
            score(subject, item, same_page).map(|found| (found, item.created_at))
        })
        .collect();
    matches.sort_by(|(left, left_created), (right, right_created)| {
        right
            .confidence
            .cmp(&left.confidence)
            .then(right.strength.cmp(&left.strength))
            .then(right.shared_files.cmp(&left.shared_files))
            .then(left_created.cmp(right_created))
    });
    matches.truncate(5);
    matches.into_iter().map(|(found, _)| found).collect()
}

/// Installed mods that look like separate imports of one mod. Each pair names
/// the newer mod as the source and the older mod, which keeps its name,
/// position and conflict choices, as the target.
pub fn duplicate_pairs(installed: &[Installed]) -> Vec<DuplicatePair> {
    let pages = page_counts(installed);
    let mut ordered: Vec<&Installed> = installed.iter().collect();
    ordered.sort_by_key(|item| item.created_at);
    let mut pairs = Vec::new();
    let mut paired = HashSet::new();
    for (index, newer) in ordered.iter().enumerate().rev() {
        if paired.contains(&newer.mod_id) {
            continue;
        }
        let subject = Subject {
            name: &newer.name,
            file_name: &newer.original_filename,
            nexus_mod_id: newer.nexus_mod_id,
            destinations: &newer.destinations,
            exclude_mod_id: Some(&newer.mod_id),
        };
        let best = ordered[..index]
            .iter()
            .filter(|older| !paired.contains(&older.mod_id))
            .filter_map(|older| {
                let same_page = pages.get(&page_of(older).0).copied().unwrap_or(0);
                // Two installed copies from one page are not "the only one".
                score(&subject, older, same_page.saturating_sub(1))
            })
            .filter(|found| found.confidence >= Confidence::Likely)
            .max_by(|left, right| {
                left.confidence
                    .cmp(&right.confidence)
                    .then(left.strength.cmp(&right.strength))
                    .then(left.shared_files.cmp(&right.shared_files))
            });
        if let Some(target) = best {
            paired.insert(newer.mod_id.clone());
            paired.insert(target.mod_id.clone());
            pairs.push(DuplicatePair {
                source_mod_id: newer.mod_id.clone(),
                target,
            });
        }
    }
    pairs.reverse();
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|path| path.to_lowercase()).collect()
    }

    fn installed(id: &str, name: &str, file: &str, nexus: u64, paths: &[&str]) -> Installed {
        Installed {
            mod_id: id.into(),
            name: name.into(),
            nexus_mod_id: nexus,
            original_filename: file.into(),
            destinations: set(paths),
            created_at: id.len() as i64,
            ..Installed::default()
        }
    }

    #[test]
    fn parses_nexus_names_with_dashes_numbers_and_repeat_suffixes() {
        let parsed = parse_nexus_filename(
            "Zenitex Stealthsuit - Modular Bodysuit - ArchiveXL-12345-2-0-1700000000 (1).zip",
            None,
        )
        .unwrap();
        assert_eq!(
            parsed.name,
            "Zenitex Stealthsuit - Modular Bodysuit - ArchiveXL"
        );
        assert_eq!(
            (parsed.mod_id, parsed.version.as_str(), parsed.uploaded_at),
            (12345, "2.0", 1_700_000_000)
        );
        // A bare number in the name is ambiguous without the known mod ID.
        let known = parse_nexus_filename("Mod-2077-7780-1-21-1-1756048185.7z", Some(7780)).unwrap();
        assert_eq!(
            (known.name.as_str(), known.version.as_str()),
            ("Mod-2077", "1.21.1")
        );
        assert_eq!(
            filename_version("Codeware-7780-1-21-1-1756048185.zip", 7780),
            "1.21.1"
        );
        for name in [
            "Codeware.zip",
            "Codeware-1-2.zip",
            "Name-abc-1-1700000000.zip",
            "-12-1-1700000000.zip",
        ] {
            assert!(parse_nexus_filename(name, None).is_none(), "{name}");
        }
    }

    #[test]
    fn parses_spaced_nexus_names_to_the_minute() {
        let parsed = parse_nexus_filename(
            "Zenitex Armor Pads - GS (Shoulder Thigh) 12044 4.1 2026-08-21T11-39Z psSjsvyt1.zip",
            None,
        )
        .unwrap();
        assert_eq!(parsed.name, "Zenitex Armor Pads - GS (Shoulder Thigh)");
        assert_eq!((parsed.mod_id, parsed.version.as_str()), (12044, "4.1"));
        assert_eq!(parsed.uploaded_at, 1_787_312_340);
        assert!(parsed.uploaded_at(1_787_312_399) && !parsed.uploaded_at(1_787_312_400));
        assert!(
            parse_nexus_filename("Name 12044 4.1 2026-13-01T11-39Z token1.zip", None).is_none()
        );
        assert!(parse_nexus_filename("Plain Name With Words.zip", None).is_none());
        assert_eq!(
            filename_version(
                "Zenitex Core Dependency 16356 5.1.8 2026-08-21T11-39Z JSKWSQkA8.zip",
                0
            ),
            "5.1.8"
        );
    }

    #[test]
    fn variant_files_from_one_page_are_not_versions_of_each_other() {
        // Real library shape: base and Garment Support files, same page and version.
        let base = installed(
            "a",
            "Zenitex Combat Pants",
            "Zenitex Combat Pants 20479 2.0 2026-08-02T20-35Z JSKWSQp14.zip",
            20479,
            &[
                "archive/pc/mod/zx_pants.archive",
                "archive/pc/mod/zx_pants.xl",
            ],
        );
        let gs = installed(
            "bb",
            "Zenitex Combat Pants - GS",
            "Zenitex Combat Pants - GS 20479 2.0 2026-08-02T20-36Z tvQTvsKda.zip",
            20479,
            &[
                "archive/pc/mod/zx_pants.archive",
                "archive/pc/mod/zx_pants_gs.xl",
            ],
        );
        assert!(duplicate_pairs(&[base.clone(), gs.clone()]).is_empty());
        // A newer base file is still recognized as an update of the base only.
        let destinations = set(&[
            "archive/pc/mod/zx_pants.archive",
            "archive/pc/mod/zx_pants.xl",
        ]);
        let found = find_matches(
            &Subject {
                name: "Zenitex Combat Pants 20479 2.1 2026-09-01T10-00Z AbCdEf123",
                file_name: "Zenitex Combat Pants 20479 2.1 2026-09-01T10-00Z AbCdEf123.zip",
                nexus_mod_id: 0,
                destinations: &destinations,
                exclude_mod_id: None,
            },
            &[base, gs],
        );
        assert_eq!(found[0].mod_id, "a");
        assert_eq!(found[0].confidence, Confidence::Likely);
        assert_eq!(found[1].confidence, Confidence::Possible);
        assert!(
            found[1]
                .reasons
                .iter()
                .any(|reason| reason.contains("variant"))
        );
        assert_eq!(crate::mod_matching::tests::preselected(&found), Some("a"));
    }

    fn preselected(found: &[Match]) -> Option<&str> {
        // Mirrors the desktop rule: a certain match, or one likely match.
        let top = found.first()?;
        let second = found.get(1).map(|item| item.confidence);
        (top.confidence == Confidence::Certain
            || (top.confidence == Confidence::Likely && second < Some(Confidence::Likely)))
        .then_some(top.mod_id.as_str())
    }

    #[test]
    fn update_found_by_check_is_certain_and_ranked_first() {
        let mut old = installed(
            "old",
            "Zenitex Stealthsuit",
            "Zenitex Stealthsuit-12345-1-0-1600000000.zip",
            12345,
            &["archive/pc/mod/zenitex.archive"],
        );
        old.update_uploaded_at = Some(1_700_000_000);
        old.update_version = "2.0".into();
        let other = installed(
            "other",
            "Codeware",
            "Codeware-7780-1-21-1-1756048185.zip",
            7780,
            &["red4ext/plugins/codeware/codeware.dll"],
        );
        let destinations = set(&["archive/pc/mod/zenitex_v2.archive"]);
        let found = find_matches(
            &Subject {
                name: "Zenitex Stealthsuit-12345-2-0-1700000000",
                file_name: "Zenitex Stealthsuit-12345-2-0-1700000000.zip",
                nexus_mod_id: 0,
                destinations: &destinations,
                exclude_mod_id: None,
            },
            &[other, old],
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].mod_id, "old");
        assert_eq!(found[0].confidence, Confidence::Certain);
        assert_eq!((found[0].added_files, found[0].removed_files), (1, 1));
    }

    #[test]
    fn file_overlap_and_names_suggest_without_nexus_metadata() {
        let old = installed(
            "old",
            "Better Lights",
            "Better Lights v1.zip",
            0,
            &["a.archive", "b.archive", "c.xl"],
        );
        let destinations = set(&["a.archive", "b.archive", "c.xl", "d.archive"]);
        let found = find_matches(
            &Subject {
                name: "Better Lights v2",
                file_name: "Better Lights v2.zip",
                nexus_mod_id: 0,
                destinations: &destinations,
                exclude_mod_id: None,
            },
            &[old],
        );
        assert_eq!(found[0].confidence, Confidence::Likely);
        assert_eq!(found[0].shared_files, 3);
        assert!(
            found[0]
                .reasons
                .iter()
                .any(|reason| reason == "Similar name")
        );
    }

    #[test]
    fn small_patches_and_unrelated_mods_are_not_updates() {
        let big = installed(
            "big",
            "Huge Overhaul",
            "Huge Overhaul.zip",
            0,
            &[
                "a.archive",
                "b.archive",
                "c.archive",
                "d.archive",
                "shared.ini",
            ],
        );
        let destinations = set(&["shared.ini"]);
        let found = find_matches(
            &Subject {
                name: "Tiny Fix",
                file_name: "Tiny Fix.zip",
                nexus_mod_id: 0,
                destinations: &destinations,
                exclude_mod_id: None,
            },
            &[big],
        );
        assert!(found.is_empty());
    }

    #[test]
    fn optional_files_from_one_page_stay_possible() {
        let main = installed(
            "main",
            "Outfit",
            "Outfit-500-1-0-1600000000.zip",
            500,
            &["outfit.archive"],
        );
        let addon = installed(
            "addon",
            "Outfit addon",
            "Outfit addon-500-1-0-1600000001.zip",
            500,
            &["addon.archive"],
        );
        let destinations = set(&["other.archive"]);
        let found = find_matches(
            &Subject {
                name: "Recolor pack",
                file_name: "Recolor-500-1-0-1700000000.zip",
                nexus_mod_id: 0,
                destinations: &destinations,
                exclude_mod_id: None,
            },
            &[main, addon],
        );
        assert!(
            found
                .iter()
                .all(|item| item.confidence == Confidence::Possible)
        );
        assert!(
            found[0]
                .reasons
                .iter()
                .any(|reason| reason.contains("add-on"))
        );
    }

    #[test]
    fn duplicate_pairs_merge_newer_into_older_once() {
        let mut old = installed(
            "a",
            "Zenitex Stealthsuit",
            "Zenitex Stealthsuit-12345-1-0-1600000000.zip",
            12345,
            &["z.archive"],
        );
        old.update_uploaded_at = Some(1_700_000_000);
        let new = installed(
            "bb",
            "Zenitex Stealthsuit (2.0)",
            "Zenitex Stealthsuit-12345-2-0-1700000000.zip",
            12345,
            &["z.archive"],
        );
        let unrelated = installed("ccc", "Codeware", "Codeware.zip", 7780, &["codeware.dll"]);
        let pairs = duplicate_pairs(&[unrelated, new, old]);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].source_mod_id, "bb");
        assert_eq!(pairs[0].target.mod_id, "a");
        assert_eq!(pairs[0].target.confidence, Confidence::Certain);
    }
}
