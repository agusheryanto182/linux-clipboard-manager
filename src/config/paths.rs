//! XDG directory resolution and app-data permission helpers.

use std::fs::{self, Metadata, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const APP_DIRECTORY_MODE: u32 = 0o700;

#[derive(Debug)]
pub enum XdgPathError {
    MissingHome,
    RelativePath(PathBuf),
    UnsafePath(PathBuf),
    Io(io::Error),
}

pub type DataPathError = XdgPathError;
pub type ConfigPathError = XdgPathError;

impl std::fmt::Display for XdgPathError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingHome => formatter.write_str("HOME is not set for the XDG fallback"),
            Self::RelativePath(path) => {
                write!(formatter, "XDG path must be absolute: {}", path.display())
            }
            Self::UnsafePath(path) => {
                write!(
                    formatter,
                    "refusing unsafe application directory: {}",
                    path.display()
                )
            }
            Self::Io(_) => formatter.write_str("application directory operation failed"),
        }
    }
}

impl std::error::Error for XdgPathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for XdgPathError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn resolve_data_directory(
    xdg_data_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, DataPathError> {
    resolve_xdg_directory(xdg_data_home, home, ".local/share")
}

pub fn resolve_config_directory(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, ConfigPathError> {
    resolve_xdg_directory(xdg_config_home, home, ".config")
}

pub fn ensure_data_directory(app_directory: &Path) -> Result<PathBuf, DataPathError> {
    ensure_private_app_directory(app_directory)
}

pub fn ensure_config_directory(app_directory: &Path) -> Result<PathBuf, ConfigPathError> {
    ensure_private_app_directory(app_directory)
}

fn resolve_xdg_directory(
    xdg_home: Option<&Path>,
    home: Option<&Path>,
    fallback: &str,
) -> Result<PathBuf, XdgPathError> {
    let base = match xdg_home {
        Some(path) => path.to_path_buf(),
        None => home.ok_or(XdgPathError::MissingHome)?.join(fallback),
    };
    if !base.is_absolute() {
        return Err(XdgPathError::RelativePath(base));
    }
    Ok(base.join("clipboard"))
}

fn ensure_private_app_directory(app_directory: &Path) -> Result<PathBuf, DataPathError> {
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
