use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::Serialize;
use tauri::AppHandle;

const CONFIG_FILE_NAME: &str = "credential-accounts.txt";
const READ_ERROR: &str = "无法读取账号配置文件";
const SAVE_ERROR: &str = "无法保存账号配置文件";
const OPEN_ERROR: &str = "无法打开账号配置文件";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CredentialConfig {
    pub(crate) path: String,
    pub(crate) content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConfigFingerprint {
    len: u64,
    modified: Option<SystemTime>,
}

pub(super) fn fingerprint(path: &Path) -> Option<ConfigFingerprint> {
    let metadata = fs::metadata(path).ok()?;
    Some(ConfigFingerprint {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

pub(super) fn path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::app_paths::app_data_dir(app)?.join(CONFIG_FILE_NAME))
}

pub(super) fn load_from_path(path: &Path) -> Result<CredentialConfig, String> {
    let content = match fs::read_to_string(path) {
        Ok(raw) => raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_string(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{READ_ERROR}: {error}")),
    };
    Ok(CredentialConfig {
        path: path.to_string_lossy().into_owned(),
        content,
    })
}

pub(super) fn save_to_path(path: &Path, content: &str) -> Result<CredentialConfig, String> {
    let normalized = content.replace("\r\n", "\n");
    crate::store_lock::atomic_write(path, normalized.as_bytes())
        .map_err(|error| format!("{SAVE_ERROR}: {error}"))?;
    Ok(CredentialConfig {
        path: path.to_string_lossy().into_owned(),
        content: normalized,
    })
}

pub(super) fn ensure_exists(path: &Path) -> Result<(), String> {
    if !path.exists() {
        crate::store_lock::atomic_write(path, b"")
            .map_err(|error| format!("{SAVE_ERROR}: {error}"))?;
    }
    Ok(())
}

pub(super) fn open_path(path: &Path) -> Result<String, String> {
    ensure_exists(path)?;
    let path_str = path.to_string_lossy().into_owned();

    #[cfg(target_os = "windows")]
    {
        crate::utils::new_background_command("explorer.exe")
            .arg(path)
            .spawn()
            .map_err(|error| format!("{OPEN_ERROR}: {error}"))?;
        return Ok(path_str);
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|error| format!("{OPEN_ERROR}: {error}"))?;
        return Ok(path_str);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|error| format!("{OPEN_ERROR}: {error}"))?;
        return Ok(path_str);
    }

    #[cfg(not(any(target_os = "windows", unix)))]
    {
        Err(OPEN_ERROR.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_empty_when_missing_and_persists_multiline_config() {
        let dir = std::env::temp_dir().join(format!("codex-cred-cfg-{}", uuid::Uuid::new_v4()));
        let path = dir.join(CONFIG_FILE_NAME);

        let initial = load_from_path(&path).unwrap();
        assert_eq!(initial.content, "");
        assert_eq!(initial.path, path.to_string_lossy());

        let sample = "first@example.org----p@ss^%#----MZXW6===\r\nsecond@example.org----pw2----GEZDGNBVGY3TQOJQ\r\n";
        let saved = save_to_path(&path, sample).unwrap();
        assert_eq!(
            saved.content,
            "first@example.org----p@ss^%#----MZXW6===\nsecond@example.org----pw2----GEZDGNBVGY3TQOJQ\n"
        );
        assert_eq!(load_from_path(&path).unwrap().content, saved.content);

        // UTF-8 BOM written by external editors is stripped transparently.
        fs::write(&path, format!("\u{feff}{}", saved.content)).unwrap();
        assert_eq!(load_from_path(&path).unwrap().content, saved.content);

        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
