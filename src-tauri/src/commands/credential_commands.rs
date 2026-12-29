//! 凭据加密保险箱 IPC 命令。

use tauri::{AppHandle, Manager};
use tauri_specta::Event;

use crate::credential_vault::{CredentialVault, CredentialVaultStatus};
use crate::errors::{CommandError, CommandErrorKind, CommandResult};
use crate::events::CredentialVaultChangedEvent;
use crate::extensions::AppHandleExt;
use crate::responses::LoginRespData;

fn publish_vault_status(app: &AppHandle, status: &CredentialVaultStatus) {
    if let Err(error) = (CredentialVaultChangedEvent {
        status: status.clone(),
    })
    .emit(app)
    {
        tracing::warn!(%error, "推送凭据保险箱状态事件失败");
    }
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)]
pub fn get_credential_vault_status(app: AppHandle) -> CredentialVaultStatus {
    app.state::<CredentialVault>().status()
}

#[tauri::command(async)]
#[specta::specta]
pub async fn save_credentials(
    app: AppHandle,
    username: String,
    password: String,
    auto_login: bool,
    passphrase: Option<String>,
) -> CommandResult<CredentialVaultStatus> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = app
            .state::<CredentialVault>()
            .save(&username, &password, auto_login, passphrase.as_deref())
            .map_err(|err| {
                CommandError::with_kind("保存登录凭据失败", err, CommandErrorKind::Auth)
            })?;
        publish_vault_status(&app, &status);
        Ok(status)
    })
    .await
    .map_err(|err| CommandError::from("保存登录凭据任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn login_with_saved_credentials(
    app: AppHandle,
    passphrase: Option<String>,
) -> CommandResult<LoginRespData> {
    let app_for_unlock = app.clone();
    let creds = tauri::async_runtime::spawn_blocking(move || {
        let vault = app_for_unlock.state::<CredentialVault>();
        let was_locked = vault.status().locked;
        let creds = vault
            .resolve_credentials(passphrase.as_deref())
            .map_err(|err| CommandError::with_kind("解锁凭据失败", err, CommandErrorKind::Auth))?;
        let next_status = vault.status();
        if was_locked && !next_status.locked {
            publish_vault_status(&app_for_unlock, &next_status);
        }
        Ok::<_, CommandError>(creds)
    })
    .await
    .map_err(|err| CommandError::from("读取已保存凭据失败", err))??;

    let jm_client = app.get_jm_client();
    jm_client
        .login(&creds.username, &creds.password)
        .await
        .map_err(|err| CommandError::from("使用已保存凭据登录失败", err))
}

#[tauri::command(async)]
#[specta::specta]
pub async fn unlock_credential_vault(
    app: AppHandle,
    passphrase: String,
) -> CommandResult<CredentialVaultStatus> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = app
            .state::<CredentialVault>()
            .unlock(&passphrase)
            .map_err(|err| {
                CommandError::with_kind("解锁保险箱失败", err, CommandErrorKind::Auth)
            })?;
        publish_vault_status(&app, &status);
        Ok(status)
    })
    .await
    .map_err(|err| CommandError::from("解锁保险箱任务失败", err))?
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)]
pub fn lock_credential_vault(app: AppHandle) -> CredentialVaultStatus {
    let status = app.state::<CredentialVault>().lock();
    publish_vault_status(&app, &status);
    status
}

#[tauri::command(async)]
#[specta::specta]
pub async fn set_credential_master_passphrase(
    app: AppHandle,
    current_passphrase: Option<String>,
    new_passphrase: String,
) -> CommandResult<CredentialVaultStatus> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = app
            .state::<CredentialVault>()
            .set_master_passphrase(current_passphrase.as_deref(), &new_passphrase)
            .map_err(|err| {
                CommandError::with_kind("设置主口令失败", err, CommandErrorKind::Auth)
            })?;
        publish_vault_status(&app, &status);
        Ok(status)
    })
    .await
    .map_err(|err| CommandError::from("设置主口令任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn disable_credential_master_passphrase(
    app: AppHandle,
    current_passphrase: String,
) -> CommandResult<CredentialVaultStatus> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = app
            .state::<CredentialVault>()
            .disable_master_passphrase(&current_passphrase)
            .map_err(|err| {
                CommandError::with_kind("关闭主口令失败", err, CommandErrorKind::Auth)
            })?;
        publish_vault_status(&app, &status);
        Ok(status)
    })
    .await
    .map_err(|err| CommandError::from("关闭主口令任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn set_credential_auto_login(
    app: AppHandle,
    enabled: bool,
) -> CommandResult<CredentialVaultStatus> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = app
            .state::<CredentialVault>()
            .set_auto_login(enabled)
            .map_err(|err| CommandError::from("更新自动登录设置失败", err))?;
        publish_vault_status(&app, &status);
        Ok(status)
    })
    .await
    .map_err(|err| CommandError::from("更新自动登录设置任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn clear_saved_credentials(app: AppHandle) -> CommandResult<CredentialVaultStatus> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = app
            .state::<CredentialVault>()
            .clear()
            .map_err(|err| CommandError::from("清除已保存凭据失败", err))?;
        publish_vault_status(&app, &status);
        Ok(status)
    })
    .await
    .map_err(|err| CommandError::from("清除已保存凭据任务失败", err))?
}
