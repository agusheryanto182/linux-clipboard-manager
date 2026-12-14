//! XDG directory resolution and app-data permission helpers.

use std::fs::{self, Metadata, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const APP_DIRECTORY_MODE: u32 = 0o700;

#[derive(Debug)]
pub enum DataPathError {
    MissingHome,
    RelativePath(PathBuf),
    UnsafePath(PathBuf),
    Io(io::Error),
}

impl std::fmt::Display for DataPathError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingHome => formatter.write_str("HOME is not set for the XDG data fallback"),
            Self::RelativePath(path) => {
                write!(
                    formatter,
                    "XDG data path must be absolute: {}",
                    path.display()
                )
            }
            Self::UnsafePath(path) => {
                write!(
                    formatter,
                    "refusing unsafe clipboard data directory: {}",
                    path.display()
                )
            }
            Self::Io(_) => formatter.write_str("clipboard data directory operation failed"),
        }
    }
}

impl std::error::Error for DataPathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for DataPathError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn resolve_data_directory(
    xdg_data_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, DataPathError> {
    let data_home = match xdg_data_home {
        Some(path) => path.to_path_buf(),
        None => home.ok_or(DataPathError::MissingHome)?.join(".local/share"),
    };
    if !data_home.is_absolute() {
        return Err(DataPathError::RelativePath(data_home));
    }
    Ok(data_home.join("clipboard"))
}

pub fn ensure_data_directory(app_directory: &Path) -> Result<PathBuf, DataPathError> {
    if !app_directory.is_absolute() {
        return Err(DataPathError::RelativePath(app_directory.to_path_buf()));
    }
    let parent = app_directory
        .parent()
        .ok_or_else(|| DataPathError::UnsafePath(app_directory.to_path_buf()))?;
    fs::create_dir_all(parent)?;
    let parent_metadata = fs::metadata(parent)?;
    if !parent_metadata.is_dir() {
        return Err(DataPathError::UnsafePath(parent.to_path_buf()));
    }

    match fs::symlink_metadata(app_directory) {
        Ok(metadata) => validate_app_directory(app_directory, &metadata, parent_metadata.uid())?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(app_directory)?;
            fs::set_permissions(app_directory, Permissions::from_mode(APP_DIRECTORY_MODE))?;
            let metadata = fs::symlink_metadata(app_directory)?;
            validate_app_directory(app_directory, &metadata, parent_metadata.uid())?;
        }
        Err(error) => return Err(DataPathError::Io(error)),
    }
    Ok(app_directory.to_path_buf())
}

fn validate_app_directory(
    path: &Path,
    metadata: &Metadata,
    expected_uid: u32,
) -> Result<(), DataPathError> {
    if !metadata.file_type().is_dir()
        || metadata.uid() != expected_uid
        || metadata.permissions().mode() & 0o777 != APP_DIRECTORY_MODE
    {
        return Err(DataPathError::UnsafePath(path.to_path_buf()));
    }
    Ok(())
}
