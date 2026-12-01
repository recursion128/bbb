//! What a save directory has to look like before it is read, and the
//! resource budgets a read may not exceed.
//!
//! Split out of `world_storage.rs`.

use crate::atomic_file::io_error;
use bbb_server_types::save::{Java26LevelKey, SaveError, SaveResult, WorldSavePaths};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub fn validate_dimension_storage(
    paths: &WorldSavePaths,
    level_keys: &[Java26LevelKey],
) -> SaveResult<()> {
    validate_level_key_roots(paths, level_keys)?;
    reject_managed_symlinks(paths, level_keys)
}

/// Rejects level keys that normalize to the same storage directory or place a
/// level directory directly on top of another level's managed storage file
/// (`region|entities|poi/r.*.mca|c.*.mcc`, `data/<ns>/*.dat`), while allowing
/// non-colliding nested dimension IDs such as `example:sky` alongside
/// `example:sky/islands` or `example:sky/region/islands`
/// (`DimensionType.java:115-117`).
fn validate_level_key_roots(
    paths: &WorldSavePaths,
    level_keys: &[Java26LevelKey],
) -> SaveResult<()> {
    let mut normalized_roots: Vec<(PathBuf, Vec<String>)> = Vec::with_capacity(level_keys.len());
    let mut seen = BTreeSet::new();
    for key in level_keys {
        let relative = key.storage_relative_path();
        let segments = normalized_level_segments(key);
        if !seen.insert(segments.clone()) {
            return Err(SaveError::InvalidPath {
                path: paths.root().join("dimensions").join(relative),
                detail: "level keys resolve to the same managed directory",
            });
        }
        normalized_roots.push((relative, segments));
    }

    for (index, (relative, segments)) in normalized_roots.iter().enumerate() {
        for (other_index, (_, other_segments)) in normalized_roots.iter().enumerate() {
            if index == other_index {
                continue;
            }
            if let Some(remainder) = segments.strip_prefix(other_segments.as_slice()) {
                if collides_with_managed_storage_file(remainder) {
                    return Err(SaveError::InvalidPath {
                        path: paths.root().join("dimensions").join(relative),
                        detail:
                            "level directory collides with another level's managed storage file",
                    });
                }
            }
        }
    }
    Ok(())
}

fn normalized_level_segments(key: &Java26LevelKey) -> Vec<String> {
    let mut segments = Vec::new();
    segments.push(normalize_storage_segment(key.namespace()));
    for segment in key.path().split('/') {
        segments.push(normalize_storage_segment(segment));
    }
    segments
}

fn normalize_storage_segment(segment: &str) -> String {
    // Windows strips trailing `.` from path segments and compares case-insensitively.
    segment.trim_end_matches('.').to_ascii_lowercase()
}

fn collides_with_managed_storage_file(remainder: &[String]) -> bool {
    match remainder {
        [kind, file, ..]
            if matches!(kind.as_str(), "region" | "entities" | "poi")
                && is_managed_region_file_name(file) =>
        {
            true
        }
        [kind, _namespace, file, ..] if kind == "data" && is_managed_data_file_name(file) => true,
        _ => false,
    }
}

fn is_managed_region_file_name(segment: &str) -> bool {
    super::region_discovery::parse_region_file_name(segment).is_some()
        || is_external_chunk_file_name(segment)
        || is_staged_external_chunk_file_name(segment)
}

fn is_external_chunk_file_name(segment: &str) -> bool {
    let Some(body) = segment
        .strip_prefix("c.")
        .and_then(|rest| rest.strip_suffix(".mcc"))
    else {
        return false;
    };
    let Some((x, z)) = body.split_once('.') else {
        return false;
    };
    if z.contains('.') {
        return false;
    }
    x.parse::<i32>().ok().is_some_and(|v| v.to_string() == x)
        && z.parse::<i32>().ok().is_some_and(|v| v.to_string() == z)
}

fn is_staged_external_chunk_file_name(segment: &str) -> bool {
    let Some(body) = segment
        .strip_prefix(".c.")
        .and_then(|rest| rest.strip_suffix(".mcc"))
    else {
        return false;
    };
    let mut parts = body.split('.');
    let (Some(x), Some(z), Some(sector), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let Some(offset) = sector.strip_prefix('s') else {
        return false;
    };
    x.parse::<i32>().ok().is_some_and(|v| v.to_string() == x)
        && z.parse::<i32>().ok().is_some_and(|v| v.to_string() == z)
        && offset
            .parse::<u32>()
            .ok()
            .is_some_and(|v| v.to_string() == offset)
}

fn is_managed_data_file_name(segment: &str) -> bool {
    segment.ends_with(".dat") || segment.ends_with(".dat_old")
}

pub fn reject_symlink_root(root: &Path) -> SaveResult<()> {
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(SaveError::InvalidPath {
            path: root.to_path_buf(),
            detail: "world root must not be a symbolic link",
        }),
        Ok(metadata) if !metadata.is_dir() => Err(SaveError::InvalidPath {
            path: root.to_path_buf(),
            detail: "world root must be a directory",
        }),
        Ok(_) => Ok(()),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(io_error("reading world root metadata", root, source)),
    }
}

pub fn reject_global_managed_symlinks(paths: &WorldSavePaths) -> SaveResult<()> {
    let mut managed = vec![
        paths.level_dat(),
        paths.level_dat_old(),
        paths.session_lock(),
        paths.saved_data_dir(),
        paths.saved_data_dir().join("minecraft"),
        crate::wandering_trader_schema::wandering_trader_dat(paths),
        paths.maps_dir(),
        paths.root().join("players"),
        paths.player_data_dir(),
        paths.player_stats_dir(),
        crate::player_advancements::player_advancements_dir(paths),
        paths.root().join("dimensions"),
    ];
    reject_symlinks(managed.drain(..))
}

pub fn reject_managed_symlinks(
    paths: &WorldSavePaths,
    level_keys: &[Java26LevelKey],
) -> SaveResult<()> {
    reject_global_managed_symlinks(paths)?;
    let dimensions_root = paths.root().join("dimensions");
    let mut managed = Vec::new();
    for key in level_keys {
        let mut ancestor = dimensions_root.clone();
        for component in key.storage_relative_path().components() {
            ancestor.push(component);
            managed.push(ancestor.clone());
        }
        let dimension_root = paths.dimension_dir(key);
        managed.push(dimension_root.clone());
        managed.push(dimension_root.join("region"));
        managed.push(dimension_root.join("entities"));
        managed.push(dimension_root.join("poi"));
        managed.push(dimension_root.join("data"));
        managed.push(dimension_root.join("data").join("minecraft"));
    }
    reject_symlinks(managed)
}

fn reject_symlinks(paths: impl IntoIterator<Item = PathBuf>) -> SaveResult<()> {
    for path in paths {
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(SaveError::InvalidPath {
                path,
                detail: "managed world-save path must not be a symbolic link",
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_dimension_ids_are_allowed_unless_colliding_with_managed_storage() {
        let paths = WorldSavePaths::new("world").unwrap();
        let nested_ok = vec![
            Java26LevelKey::parse("example:sky").unwrap(),
            Java26LevelKey::parse("example:sky/islands").unwrap(),
            Java26LevelKey::parse("example:sky/islands/upper").unwrap(),
            Java26LevelKey::parse("example:sky/region/islands").unwrap(),
            Java26LevelKey::parse("example:sky/data/minecraft/islands").unwrap(),
        ];
        validate_level_key_roots(&paths, &nested_ok).unwrap();

        for colliding in [
            "example:sky",
            "example:sky.",
            "example:sky/region/r.0.0.mca",
            "example:sky/region./r.0.0.mca",
            "example:sky/region/r.0.0.mca.",
            "example:sky/region/c.0.0.mcc",
            "example:sky/entities/r.-1.2.mca/nested",
            "example:sky/poi/.c.0.0.s2.mcc",
            "example:sky/data/minecraft/world_border.dat",
            "example:sky/data/minecraft/raids.dat/nested",
            "example:sky/data./minecraft/chunk_tickets.dat.",
        ] {
            let keys = vec![
                Java26LevelKey::parse("example:sky").unwrap(),
                Java26LevelKey::parse(colliding).unwrap(),
            ];
            assert!(
                matches!(
                    validate_level_key_roots(&paths, &keys),
                    Err(SaveError::InvalidPath { .. })
                ),
                "expected collision for {colliding}"
            );
        }
    }
}
