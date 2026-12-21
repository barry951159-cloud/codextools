use std::{fs, path::Path};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use windows::Win32::{
    Foundation::{LocalFree, HLOCAL},
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};

const READ_ERROR: &str = "无法读取本机 5SIM 配置，请重新保存 Token";
const SAVE_ERROR: &str = "无法保存本机 5SIM 配置";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    protected_token: String,
}

pub(super) fn path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map(|dir| dir.join("fivesim.json"))
        .map_err(|e| e.to_string())
}

fn dpapi(bytes: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // DPAPI allocates the result with LocalAlloc. Copy it before releasing it.
    unsafe {
        if protect {
            CryptProtectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
            .map_err(|_| SAVE_ERROR)?;
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
            .map_err(|_| READ_ERROR)?;
        }
        let data = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(data)
    }
}

pub(super) fn save(path: &Path, token: &str) -> Result<(), String> {
    let config = Config {
        protected_token: STANDARD.encode(dpapi(token.as_bytes(), true)?),
    };
    let json = serde_json::to_vec(&config).map_err(|_| SAVE_ERROR)?;
    crate::store_lock::atomic_write(path, &json).map_err(|_| SAVE_ERROR.to_string())
}

pub(super) fn load(path: &Path) -> Result<String, String> {
    let data = fs::read(path).map_err(|_| READ_ERROR)?;
    let config: Config = serde_json::from_slice(&data).map_err(|_| READ_ERROR)?;
    let protected = STANDARD
        .decode(config.protected_token)
        .map_err(|_| READ_ERROR)?;
    String::from_utf8(dpapi(&protected, false)?).map_err(|_| READ_ERROR.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_replaces_token_without_plaintext() {
        let dir = std::env::temp_dir().join(format!("codex-config-{}", uuid::Uuid::new_v4()));
        let path = dir.join("fivesim.json");
        for token in ["synthetic-first-token", "synthetic-second-token"] {
            save(&path, token).unwrap();
            assert!(!fs::read_to_string(&path).unwrap().contains(token));
            assert_eq!(load(&path).unwrap(), token);
        }
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
