use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use super::sms_provider::SmsProvider;

const CONFIG_FILE_NAME: &str = "smspool.json";
const READ_ERROR: &str = "无法读取 SMSPool 配置文件";
const SAVE_ERROR: &str = "无法保存 SMSPool 配置文件";
const OPEN_ERROR: &str = "无法打开 SMSPool 配置文件";
const MISSING_KEY_ERROR: &str = "请先保存 SMSPool API Key";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileConfig {
    #[serde(default)]
    pub(super) provider: SmsProvider,
    #[serde(default)]
    pub(super) api_key: String,
}

pub(super) fn path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::app_paths::app_data_dir(app)?.join(CONFIG_FILE_NAME))
}

pub(super) fn load_from_path(path: &Path) -> Result<FileConfig, String> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FileConfig::default());
        }
        Err(error) => return Err(format!("{READ_ERROR}: {error}")),
    };
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw).trim();
    if trimmed.is_empty() {
        return Ok(FileConfig::default());
    }
    let mut config: FileConfig =
        serde_json::from_str(trimmed).map_err(|_| READ_ERROR.to_string())?;
    config.api_key = config.api_key.trim().to_string();
    Ok(config)
}

pub(super) fn save_to_path(path: &Path, config: &FileConfig) -> Result<FileConfig, String> {
    let normalized = FileConfig {
        provider: config.provider,
        api_key: config.api_key.trim().to_string(),
    };
    let mut json = serde_json::to_vec_pretty(&normalized).map_err(|_| SAVE_ERROR.to_string())?;
    json.push(b'\n');
    crate::store_lock::atomic_write(path, &json)
        .map_err(|error| format!("{SAVE_ERROR}: {error}"))?;
    Ok(normalized)
}

pub(super) fn set_provider(path: &Path, provider: SmsProvider) -> Result<FileConfig, String> {
    let mut config = load_from_path(path)?;
    config.provider = provider;
    save_to_path(path, &config)
}

pub(super) fn save_api_key(path: &Path, api_key: &str) -> Result<FileConfig, String> {
    let mut config = load_from_path(path)?;
    config.api_key = api_key.trim().to_string();
    save_to_path(path, &config)
}

pub(super) fn load_api_key(path: &Path) -> Result<String, String> {
    let config = load_from_path(path)?;
    if config.api_key.is_empty() {
        return Err(MISSING_KEY_ERROR.into());
    }
    Ok(config.api_key)
}

pub(super) fn ensure_exists(path: &Path) -> Result<(), String> {
    if !path.exists() {
        save_to_path(path, &FileConfig::default())?;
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
    fn defaults_to_smspool_and_persists_provider_and_api_key() {
        let dir = std::env::temp_dir().join(format!("codex-smspool-cfg-{}", uuid::Uuid::new_v4()));
        let path = dir.join(CONFIG_FILE_NAME);

        let initial = load_from_path(&path).unwrap();
        assert_eq!(initial.provider, SmsProvider::Smspool);
        assert!(initial.api_key.is_empty());
        assert!(load_api_key(&path).is_err());

        save_api_key(&path, "  synthetic-smspool-key  ").unwrap();
        assert_eq!(load_api_key(&path).unwrap(), "synthetic-smspool-key");

        set_provider(&path, SmsProvider::Fivesim).unwrap();
        let reloaded = load_from_path(&path).unwrap();
        assert_eq!(reloaded.provider, SmsProvider::Fivesim);
        assert_eq!(reloaded.api_key, "synthetic-smspool-key");

        fs::write(&path, "\u{feff}{\"apiKey\":\"bom-key\"}\n").unwrap();
        let from_bom = load_from_path(&path).unwrap();
        assert_eq!(from_bom.provider, SmsProvider::Smspool);
        assert_eq!(from_bom.api_key, "bom-key");

        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
