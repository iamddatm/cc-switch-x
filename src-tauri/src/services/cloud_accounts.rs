//! WebDAV 账号的加密导出与导入。
//!
//! 导出文件是 JSON 信封：格式/版本/盐/nonce 明文，账号与密码用口令派生密钥加密。
//! 口令不落盘；导入时必须用同一个口令解密，错误口令与损坏文件统一报「口令错误或文件已损坏」。

use crate::error::AppError;
use crate::net::webdav;
use crate::services::settings::webdav_secret_ref;
use crate::settings::{
    self, active_webdav_account, effective_webdav_accounts, validate_webdav_account_id,
    AppSettings, CloudProvider, WebDavAccount,
};
use crate::store::secrets::Secrets;
use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

const EXPORT_FORMAT: &str = "cc-switch-x.webdav-accounts";
const EXPORT_VERSION: u32 = 1;
const EXPORT_KDF: &str = "argon2id";
const EXPORT_CIPHER: &str = "aes-256-gcm";
/// 导入文件上限：账号文件只有几 KB，超过这个大小的一律当异常输入。
const MAX_IMPORT_BYTES: u64 = 1024 * 1024;
const MIN_EXPORT_PASSPHRASE_LEN: usize = 8;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;

/// 导入策略：合并保留已有账号（按 id / 地址+用户名去重），替换则整套覆盖。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportMode {
    Merge,
    Replace,
}

/// 解密后的导入预览：只暴露展示字段，不回传密码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavAccountPreview {
    pub base_url: String,
    pub username: String,
    pub remote_dir: String,
    pub has_password: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavAccountsPreview {
    pub accounts: Vec<WebDavAccountPreview>,
    pub active_webdav: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    format: String,
    version: u32,
    kdf: String,
    cipher: String,
    salt: String,
    nonce: String,
    data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    #[serde(default)]
    accounts: Vec<PayloadAccount>,
    #[serde(default)]
    active_webdav: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PayloadAccount {
    #[serde(default)]
    id: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    username: String,
    #[serde(default = "default_remote_dir")]
    remote_dir: String,
    #[serde(default)]
    password: String,
}

struct ImportedAccount {
    account: WebDavAccount,
    password: String,
}

fn default_remote_dir() -> String {
    "ccswitchx".to_string()
}

fn invalid_file(message: &str) -> AppError {
    AppError::InvalidInput(message.to_string())
}

fn validate_export_passphrase(passphrase: &str) -> Result<(), AppError> {
    if passphrase.chars().count() < MIN_EXPORT_PASSPHRASE_LEN {
        return Err(AppError::InvalidInput(format!(
            "导出密码至少需要 {MIN_EXPORT_PASSPHRASE_LEN} 个字符"
        )));
    }
    Ok(())
}

fn validate_import_passphrase(passphrase: &str) -> Result<(), AppError> {
    if passphrase.is_empty() {
        return Err(AppError::InvalidInput("请输入导出时设置的口令".into()));
    }
    Ok(())
}

/// 口令 -> 32 字节密钥。参数取 OWASP 对 Argon2id 的最低推荐，桌面端单次数十毫秒。
fn derive_key(passphrase: &str, salt: &[u8], key: &mut [u8; 32]) -> Result<(), AppError> {
    let params = Params::new(19 * 1024, 2, 1, Some(32))
        .map_err(|error| AppError::Cloud(format!("Argon2 参数无效：{error}")))?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, key)
        .map_err(|error| AppError::Cloud(format!("口令派生密钥失败：{error}")))
}

fn encrypt(payload: &Payload, passphrase: &str) -> Result<Envelope, AppError> {
    let mut salt = [0u8; SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::getrandom(&mut salt)
        .map_err(|error| AppError::Cloud(format!("生成随机盐失败：{error}")))?;
    getrandom::getrandom(&mut nonce)
        .map_err(|error| AppError::Cloud(format!("生成随机 nonce 失败：{error}")))?;
    let mut key = [0u8; 32];
    derive_key(passphrase, &salt, &mut key)?;
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|_| AppError::Cloud("初始化加密器失败".into()))?;
    let plaintext = serde_json::to_vec(payload)?;
    let data = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext.as_ref())
        .map_err(|_| AppError::Cloud("加密账号文件失败".into()))?;
    Ok(Envelope {
        format: EXPORT_FORMAT.to_string(),
        version: EXPORT_VERSION,
        kdf: EXPORT_KDF.to_string(),
        cipher: EXPORT_CIPHER.to_string(),
        salt: BASE64.encode(salt),
        nonce: BASE64.encode(nonce),
        data: BASE64.encode(data),
    })
}

fn decrypt(envelope: &Envelope, passphrase: &str) -> Result<Payload, AppError> {
    if envelope.format != EXPORT_FORMAT {
        return Err(invalid_file("不是本应用导出的 WebDAV 账号文件"));
    }
    if envelope.version != EXPORT_VERSION
        || envelope.kdf != EXPORT_KDF
        || envelope.cipher != EXPORT_CIPHER
    {
        return Err(invalid_file("账号文件的加密格式或版本不受支持"));
    }
    let salt = BASE64
        .decode(&envelope.salt)
        .map_err(|_| invalid_file("账号文件已损坏（盐）"))?;
    let nonce = BASE64
        .decode(&envelope.nonce)
        .map_err(|_| invalid_file("账号文件已损坏（nonce）"))?;
    let data = BASE64
        .decode(&envelope.data)
        .map_err(|_| invalid_file("账号文件已损坏（密文）"))?;
    if salt.len() != SALT_LEN || nonce.len() != NONCE_LEN || data.len() < 16 {
        return Err(invalid_file("账号文件已损坏"));
    }
    let mut key = [0u8; 32];
    derive_key(passphrase, &salt, &mut key)?;
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|_| AppError::Cloud("初始化解密器失败".into()))?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), data.as_ref())
        .map_err(|_| invalid_file("口令错误或账号文件已损坏"))?;
    serde_json::from_slice(&plaintext).map_err(|_| invalid_file("账号文件内容已损坏"))
}

fn read_envelope(path: &Path) -> Result<Envelope, AppError> {
    let metadata = std::fs::metadata(path)?;
    if metadata.len() > MAX_IMPORT_BYTES {
        return Err(invalid_file("账号文件过大，可能不是本应用导出的文件"));
    }
    let bytes = std::fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid_file("不是有效的账号导出文件"))
}

/// 校验并规范化导入文件里的账号；账号 id 允许为空，落盘时再生成。
fn normalize_payload(payload: Payload) -> Result<(Vec<ImportedAccount>, Option<String>), AppError> {
    if payload.accounts.is_empty() {
        return Err(invalid_file("账号文件里没有账号"));
    }
    if payload.accounts.len() > settings::MAX_WEBDAV_ACCOUNTS {
        return Err(invalid_file(&format!(
            "账号文件里的账号超过 {} 个",
            settings::MAX_WEBDAV_ACCOUNTS
        )));
    }
    let mut accounts = Vec::with_capacity(payload.accounts.len());
    // 文件内同一地址 + 用户名只保留第一次出现的账号，与合并导入的去重口径一致。
    let mut seen_endpoints: HashSet<(String, String)> = HashSet::new();
    for raw in payload.accounts {
        let id = raw.id.trim().to_string();
        if !id.is_empty() {
            validate_webdav_account_id(&id)?;
        }
        let base_url = webdav::normalize_base_url(&raw.base_url)?;
        if base_url.is_empty() {
            return Err(invalid_file("账号文件里的账号缺少 WebDAV 地址"));
        }
        let username = raw.username.trim().to_string();
        if username.is_empty() {
            return Err(invalid_file("账号文件里的账号缺少用户名"));
        }
        let remote_dir = webdav::validate_remote_dir(&raw.remote_dir)?;
        if !seen_endpoints.insert((base_url.clone(), username.clone())) {
            continue;
        }
        accounts.push(ImportedAccount {
            account: WebDavAccount {
                id,
                base_url,
                username,
                remote_dir,
            },
            password: raw.password,
        });
    }
    Ok((accounts, payload.active_webdav))
}

fn decrypt_file(
    path: &Path,
    passphrase: &str,
) -> Result<(Vec<ImportedAccount>, Option<String>), AppError> {
    validate_import_passphrase(passphrase)?;
    let envelope = read_envelope(path)?;
    let payload = decrypt(&envelope, passphrase)?;
    normalize_payload(payload)
}

fn collect_payload(settings: &AppSettings, secrets: &Secrets) -> Result<Payload, AppError> {
    let accounts = effective_webdav_accounts(&settings.cloud);
    if accounts.is_empty() {
        return Err(AppError::InvalidInput("还没有可导出的 WebDAV 账号".into()));
    }
    let active = active_webdav_account(&settings.cloud).map(|account| account.id);
    Ok(Payload {
        accounts: accounts
            .into_iter()
            .map(|account| PayloadAccount {
                password: secrets
                    .get(&webdav_secret_ref(&account.id))
                    .unwrap_or_default()
                    .to_string(),
                id: account.id,
                base_url: account.base_url,
                username: account.username,
                remote_dir: account.remote_dir,
            })
            .collect(),
        active_webdav: active,
    })
}

/// 把当前全部 WebDAV 账号（含密码）加密写入 `output_path`，返回账号数量。
pub fn export_to_file(
    config_path: &Path,
    secrets_path: &Path,
    output_path: &Path,
    passphrase: &str,
) -> Result<usize, AppError> {
    validate_export_passphrase(passphrase)?;
    let settings = settings::load_from(config_path)?;
    let secrets = Secrets::load(secrets_path)?;
    let payload = collect_payload(&settings, &secrets)?;
    let count = payload.accounts.len();
    let envelope = encrypt(&payload, passphrase)?;
    let bytes = serde_json::to_vec_pretty(&envelope)?;
    crate::store::atomic::write_atomic(output_path, &bytes)?;
    Ok(count)
}

/// 解密并校验账号文件，返回不含密码的预览。
pub fn preview_import_file(
    path: &Path,
    passphrase: &str,
) -> Result<WebDavAccountsPreview, AppError> {
    let (accounts, active_webdav) = decrypt_file(path, passphrase)?;
    Ok(WebDavAccountsPreview {
        accounts: accounts
            .into_iter()
            .map(|imported| WebDavAccountPreview {
                base_url: imported.account.base_url,
                username: imported.account.username,
                remote_dir: imported.account.remote_dir,
                has_password: !imported.password.is_empty(),
            })
            .collect(),
        active_webdav,
    })
}

/// 生成不与现有账号冲突的 id；账号 id 同时也是密码键名。
fn fresh_account_id(used: &HashSet<String>) -> Result<String, AppError> {
    for _ in 0..16 {
        let mut bytes = [0u8; 6];
        getrandom::getrandom(&mut bytes)
            .map_err(|error| AppError::Cloud(format!("生成账号 id 失败：{error}")))?;
        let id = format!(
            "acct-{}",
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        if !used.contains(&id) {
            return Ok(id);
        }
    }
    Err(AppError::Cloud("生成账号 id 失败：随机值重复过多".into()))
}

fn connection_key(
    account: Option<&WebDavAccount>,
    password: Option<&str>,
) -> Option<(String, String, String, String, Option<String>)> {
    account.map(|account| {
        (
            account.id.clone(),
            account.base_url.clone(),
            account.username.clone(),
            account.remote_dir.clone(),
            password.map(str::to_string),
        )
    })
}

/// 按 `mode` 把账号文件合并/替换进本机设置，并落盘。
/// 返回第三项表示当前启用通道的远端是否变化；调用方据此作废旧同步基线。
pub fn import_from_file(
    config_path: &Path,
    secrets_path: &Path,
    path: &Path,
    passphrase: &str,
    mode: ImportMode,
) -> Result<(AppSettings, Secrets, bool), AppError> {
    let (imported, imported_active) = decrypt_file(path, passphrase)?;
    let mut current = settings::load_from(config_path)?;
    let mut secrets = Secrets::load(secrets_path)?;
    let previous_cloud = current.cloud.clone();
    let previous_account = active_webdav_account(&previous_cloud);
    let previous_password = previous_account.as_ref().and_then(|account| {
        secrets
            .get(&webdav_secret_ref(&account.id))
            .map(str::to_string)
    });

    let mut accounts = match mode {
        ImportMode::Merge => effective_webdav_accounts(&previous_cloud),
        ImportMode::Replace => {
            for old in effective_webdav_accounts(&previous_cloud) {
                secrets.remove(&webdav_secret_ref(&old.id));
            }
            Vec::new()
        }
    };
    let mut used_ids: HashSet<String> = accounts.iter().map(|account| account.id.clone()).collect();
    let mut used_keys: HashSet<(String, String)> = accounts
        .iter()
        .map(|account| (account.base_url.clone(), account.username.clone()))
        .collect();

    for imported in imported {
        let key = (
            imported.account.base_url.clone(),
            imported.account.username.clone(),
        );
        // 合并时地址 + 用户名相同视为同一账号：保留本机已有配置，不覆盖。
        if used_keys.contains(&key) {
            continue;
        }
        let mut account = imported.account;
        if account.id.is_empty() || used_ids.contains(&account.id) {
            account.id = fresh_account_id(&used_ids)?;
        }
        used_ids.insert(account.id.clone());
        used_keys.insert(key);
        if !imported.password.is_empty() {
            secrets.insert(&webdav_secret_ref(&account.id), &imported.password);
        }
        accounts.push(account);
    }
    if accounts.is_empty() {
        return Err(AppError::InvalidInput("导入后没有任何账号".into()));
    }
    if accounts.len() > settings::MAX_WEBDAV_ACCOUNTS {
        return Err(AppError::InvalidInput(format!(
            "合并后账号超过 {} 个，请先删除一些账号或改用替换导入",
            settings::MAX_WEBDAV_ACCOUNTS
        )));
    }

    let account_ids: HashSet<String> = accounts.iter().map(|account| account.id.clone()).collect();
    let active_id = match mode {
        // 合并时优先保留本机当前账号（旧设置文件按有效账号回退），
        // 导出文件里的选择只在它已不存在时生效。
        ImportMode::Merge => previous_account
            .as_ref()
            .map(|account| account.id.clone())
            .filter(|id| account_ids.contains(id))
            .or_else(|| {
                imported_active
                    .clone()
                    .filter(|id| account_ids.contains(id))
            })
            .or_else(|| accounts.first().map(|account| account.id.clone())),
        ImportMode::Replace => imported_active
            .clone()
            .filter(|id| account_ids.contains(id))
            .or_else(|| accounts.first().map(|account| account.id.clone())),
    };
    current.cloud.webdav_accounts = accounts;
    current.cloud.active_webdav = active_id;
    // 账号列表成为唯一真源，旧单账号字段不再保留副本。
    current.cloud.base_url.clear();
    current.cloud.username.clear();
    current.cloud.remote_dir = active_webdav_account(&current.cloud)
        .map(|account| account.remote_dir.clone())
        .unwrap_or_else(settings::default_cloud_remote_dir);

    // 启用状态只认完整配置：替换后当前账号缺密码就先停用，等用户补齐。
    if current.cloud.provider == CloudProvider::Webdav {
        let ready = active_webdav_account(&current.cloud).is_some_and(|account| {
            !account.username.is_empty()
                && secrets
                    .get(&webdav_secret_ref(&account.id))
                    .is_some_and(|value| !value.is_empty())
        });
        if !ready {
            current.cloud.enabled = false;
            current.cloud.auto_upload = false;
            current.cloud.auto_download = false;
        }
    }

    let next_account = active_webdav_account(&current.cloud);
    let next_password = next_account.as_ref().and_then(|account| {
        secrets
            .get(&webdav_secret_ref(&account.id))
            .map(str::to_string)
    });
    let connection_changed = current.cloud.provider == CloudProvider::Webdav
        && connection_key(previous_account.as_ref(), previous_password.as_deref())
            != connection_key(next_account.as_ref(), next_password.as_deref());

    secrets.save(secrets_path)?;
    settings::save_to(config_path, &current)?;
    Ok((current, secrets, connection_changed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::CloudBackupSettings;
    use tempfile::tempdir;

    fn payload() -> Payload {
        Payload {
            accounts: vec![PayloadAccount {
                id: "a".into(),
                base_url: "https://dav.example.com/dav".into(),
                username: "me".into(),
                remote_dir: "ccswitchx".into(),
                password: "pw-a".into(),
            }],
            active_webdav: Some("a".into()),
        }
    }

    #[test]
    fn encrypted_file_roundtrips_accounts_and_passwords() {
        let envelope = encrypt(&payload(), "correct horse").unwrap();
        let decoded = decrypt(&envelope, "correct horse").unwrap();
        assert_eq!(decoded.accounts.len(), 1);
        assert_eq!(decoded.accounts[0].password, "pw-a");
        assert_eq!(decoded.active_webdav.as_deref(), Some("a"));
        // 报文里不能出现明文密码或地址。
        let serialized = serde_json::to_string(&envelope).unwrap();
        assert!(!serialized.contains("pw-a"));
        assert!(!serialized.contains("dav.example.com"));
    }

    #[test]
    fn wrong_passphrase_is_rejected() {
        let envelope = encrypt(&payload(), "correct horse").unwrap();
        let error = decrypt(&envelope, "wrong passphrase").unwrap_err();
        assert!(error.to_string().contains("口令错误或账号文件已损坏"));
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let mut envelope = encrypt(&payload(), "correct horse").unwrap();
        let mut bytes = BASE64.decode(&envelope.data).unwrap();
        bytes[0] ^= 1;
        envelope.data = BASE64.encode(bytes);
        assert!(decrypt(&envelope, "correct horse").is_err());
    }

    #[test]
    fn export_requires_a_long_enough_passphrase() {
        assert!(validate_export_passphrase("short").is_err());
        assert!(validate_export_passphrase("long enough").is_ok());
    }

    #[test]
    fn normalize_rejects_accounts_without_required_fields() {
        let mut raw = payload();
        raw.accounts[0].base_url.clear();
        assert!(normalize_payload(raw).is_err());

        let mut raw = payload();
        raw.accounts[0].username.clear();
        assert!(normalize_payload(raw).is_err());
    }

    fn write_export(path: &Path, passphrase: &str, payload: &Payload) {
        let bytes = serde_json::to_vec_pretty(&encrypt(payload, passphrase).unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn seed_settings(config: &Path, secrets_path: &Path) {
        let settings = AppSettings {
            cloud: CloudBackupSettings {
                enabled: true,
                provider: CloudProvider::Webdav,
                webdav_accounts: vec![WebDavAccount {
                    id: "local".into(),
                    base_url: "https://local.example.com/dav".into(),
                    username: "local".into(),
                    remote_dir: "ccswitchx".into(),
                }],
                active_webdav: Some("local".into()),
                ..CloudBackupSettings::default()
            },
            ..AppSettings::default()
        };
        settings::save_to(config, &settings).unwrap();
        let mut secrets = Secrets::load(secrets_path).unwrap();
        secrets.insert(&webdav_secret_ref("local"), "pw-local");
        secrets.save(secrets_path).unwrap();
    }

    #[test]
    fn merge_adds_missing_accounts_and_keeps_existing_ones() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        let export = dir.path().join("accounts.json");
        seed_settings(&config, &secrets_path);
        write_export(&export, "correct horse", &payload());

        let (settings, secrets, changed) = import_from_file(
            &config,
            &secrets_path,
            &export,
            "correct horse",
            ImportMode::Merge,
        )
        .unwrap();
        assert_eq!(settings.cloud.webdav_accounts.len(), 2);
        // 合并保留本机当前账号。
        assert_eq!(settings.cloud.active_webdav.as_deref(), Some("local"));
        assert_eq!(secrets.get(&webdav_secret_ref("a")).unwrap(), "pw-a");
        assert!(!changed, "远端连接未变化时不应作废同步基线");
    }

    #[test]
    fn merge_skips_duplicate_base_url_and_username() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        let export = dir.path().join("accounts.json");
        seed_settings(&config, &secrets_path);
        let mut duplicate = payload();
        duplicate.accounts[0].base_url = "https://local.example.com/dav".into();
        duplicate.accounts[0].username = "local".into();
        duplicate.accounts[0].password = "would-overwrite".into();
        write_export(&export, "correct horse", &duplicate);

        let (settings, secrets, _) = import_from_file(
            &config,
            &secrets_path,
            &export,
            "correct horse",
            ImportMode::Merge,
        )
        .unwrap();
        assert_eq!(settings.cloud.webdav_accounts.len(), 1);
        assert_eq!(
            secrets.get(&webdav_secret_ref("local")).unwrap(),
            "pw-local"
        );
    }

    #[test]
    fn replace_deduplicates_accounts_inside_the_file() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        let export = dir.path().join("accounts.json");
        seed_settings(&config, &secrets_path);
        let mut duplicated = payload();
        let mut second = duplicated.accounts[0].clone();
        second.id = "b".into();
        second.password = "pw-b".into();
        duplicated.accounts.push(second);
        write_export(&export, "correct horse", &duplicated);

        let (settings, secrets, _) = import_from_file(
            &config,
            &secrets_path,
            &export,
            "correct horse",
            ImportMode::Replace,
        )
        .unwrap();
        assert_eq!(settings.cloud.webdav_accounts.len(), 1);
        assert_eq!(settings.cloud.webdav_accounts[0].id, "a");
        assert_eq!(secrets.get(&webdav_secret_ref("a")).unwrap(), "pw-a");
        assert!(secrets.get(&webdav_secret_ref("b")).is_none());
    }

    #[test]
    fn replace_switches_to_imported_accounts_and_removes_old_secrets() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        let export = dir.path().join("accounts.json");
        seed_settings(&config, &secrets_path);
        write_export(&export, "correct horse", &payload());

        let (settings, secrets, changed) = import_from_file(
            &config,
            &secrets_path,
            &export,
            "correct horse",
            ImportMode::Replace,
        )
        .unwrap();
        assert_eq!(settings.cloud.webdav_accounts.len(), 1);
        assert_eq!(settings.cloud.active_webdav.as_deref(), Some("a"));
        assert!(secrets.get(&webdav_secret_ref("local")).is_none());
        assert_eq!(secrets.get(&webdav_secret_ref("a")).unwrap(), "pw-a");
        assert!(changed, "当前账号变化必须作废旧同步基线");
    }

    #[test]
    fn replace_without_password_disables_the_channel() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        let export = dir.path().join("accounts.json");
        seed_settings(&config, &secrets_path);
        let mut no_password = payload();
        no_password.accounts[0].password.clear();
        write_export(&export, "correct horse", &no_password);

        let (settings, _, _) = import_from_file(
            &config,
            &secrets_path,
            &export,
            "correct horse",
            ImportMode::Replace,
        )
        .unwrap();
        assert!(!settings.cloud.enabled);
        assert!(!settings.cloud.auto_upload);
        assert!(!settings.cloud.auto_download);
    }

    #[test]
    fn preview_does_not_include_passwords() {
        let dir = tempdir().unwrap();
        let export = dir.path().join("accounts.json");
        write_export(&export, "correct horse", &payload());

        let preview = preview_import_file(&export, "correct horse").unwrap();
        assert_eq!(preview.accounts.len(), 1);
        assert!(preview.accounts[0].has_password);
        let serialized = serde_json::to_string(&preview).unwrap();
        assert!(!serialized.contains("pw-a"));
    }

    #[test]
    fn export_writes_an_encrypted_file() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("settings.json");
        let secrets_path = dir.path().join("secrets.local.json");
        let output = dir.path().join("out.json");
        seed_settings(&config, &secrets_path);

        let count = export_to_file(&config, &secrets_path, &output, "correct horse").unwrap();
        assert_eq!(count, 1);
        let raw = std::fs::read_to_string(&output).unwrap();
        assert!(!raw.contains("pw-local"));
        assert!(raw.contains(EXPORT_FORMAT));
    }
}
