use std::future::Future;

use anyhow::Context;
use parking_lot::{RwLock, RwLockReadGuard};

use crate::responses::GetUserProfileRespData;

use super::{is_authentication_error, request_login_revision};

#[derive(Default)]
pub(super) struct SessionState {
    pub(super) epoch: u64,
    /// 每次成功登录都递增；同账号刷新保持 session epoch 时仍能让排队 401 去重。
    pub(super) login_revision: u64,
    /// 当前会话对应的登录账号名（trimmed），供 401 刷新时核对配置账密是否属于同一账号。
    pub(super) login_account: String,
    pub(super) token: String,
    pub(super) profile: Option<GetUserProfileRespData>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SessionIdentity {
    pub(crate) epoch: u64,
    pub(super) uid: String,
}

impl SessionIdentity {
    pub(super) fn ensure_current(&self, state: &SessionState, action: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            state.epoch == self.epoch
                && state
                    .profile
                    .as_ref()
                    .is_some_and(|profile| profile.uid == self.uid),
            "账号已改变或退出，请重新确认{action}"
        );
        Ok(())
    }

    pub(super) fn guard_current<'a>(
        &self,
        state: &'a RwLock<SessionState>,
        action: &str,
    ) -> anyhow::Result<RwLockReadGuard<'a, SessionState>> {
        let guard = state.read();
        self.ensure_current(&guard, action)?;
        Ok(guard)
    }
}

impl SessionState {
    pub(super) fn request_credentials(
        &self,
        identity: Option<&SessionIdentity>,
        action: &str,
    ) -> anyhow::Result<(u64, String)> {
        if let Some(identity) = identity {
            identity.ensure_current(self, action)?;
        }
        Ok((self.login_revision, self.token.clone()))
    }

    pub(super) fn identity(&self) -> Option<SessionIdentity> {
        let uid = &self.profile.as_ref()?.uid;
        (!uid.is_empty()).then(|| SessionIdentity {
            epoch: self.epoch,
            uid: uid.clone(),
        })
    }

    pub(super) fn validate_login(
        &self,
        refresh: Option<&SessionIdentity>,
        uid: &str,
    ) -> anyhow::Result<()> {
        if let Some(session) = refresh {
            session.ensure_current(self, "会话刷新")?;
            anyhow::ensure!(session.uid == uid, "登录已失效，请重新登录");
        }
        Ok(())
    }

    pub(super) fn install_login(
        &mut self,
        refresh: Option<&SessionIdentity>,
        username: &str,
        token: String,
        profile: GetUserProfileRespData,
    ) -> anyhow::Result<()> {
        self.validate_login(refresh, &profile.uid)?;
        if refresh.is_none() {
            self.epoch += 1;
        }
        self.login_revision += 1;
        self.login_account = username.trim().to_owned();
        self.token = token;
        self.profile = Some(profile);
        Ok(())
    }
}

pub(super) fn refresh_already_completed(
    state: &SessionState,
    epoch: u64,
    login_revision: u64,
) -> bool {
    state.epoch == epoch && state.profile.is_some() && state.login_revision != login_revision
}

pub(super) async fn read_with_auth_refresh<T, Read, Refresh>(
    mut read: impl FnMut() -> Read,
    refresh: impl FnOnce(u64) -> Refresh,
) -> anyhow::Result<T>
where
    Read: Future<Output = anyhow::Result<T>>,
    Refresh: Future<Output = anyhow::Result<()>>,
{
    match read().await {
        Err(error) if is_authentication_error(&error) => {
            let revision = request_login_revision(&error).context("认证失败缺少请求登录代际")?;
            refresh(revision).await?;
            read().await
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, future::ready};

    use reqwest::StatusCode;

    use super::*;
    use crate::jm_client::api_failure_with_revision;

    #[test]
    fn same_uid_relogin_invalidates_batch_but_automatic_refresh_keeps_its_identity() {
        let mut state = SessionState::default();
        let profile = GetUserProfileRespData {
            uid: "fixture-uid".into(),
            ..Default::default()
        };
        state
            .install_login(None, "fixture", "first".into(), profile.clone())
            .unwrap();
        let batch = state.identity().unwrap();
        let first_revision = state.login_revision;
        let foreign_user = GetUserProfileRespData {
            uid: "other-uid".into(),
            ..Default::default()
        };
        assert!(state
            .install_login(
                Some(&batch),
                "fixture",
                "wrong".into(),
                foreign_user.clone()
            )
            .is_err());
        assert_eq!(state.token, "first");
        state
            .install_login(Some(&batch), "fixture", "refreshed".into(), profile.clone())
            .unwrap();
        assert!(refresh_already_completed(
            &state,
            batch.epoch,
            first_revision
        ));
        assert!(batch.ensure_current(&state, "下载收藏夹").is_ok());

        state
            .install_login(None, "fixture", "new-login".into(), profile)
            .unwrap();
        assert_eq!(state.profile.as_ref().unwrap().uid, batch.uid);
        assert!(batch.ensure_current(&state, "下载收藏夹").is_err());
        assert!(!refresh_already_completed(
            &state,
            batch.epoch,
            first_revision
        ));

        let current = state.identity().unwrap();
        state.profile = Some(foreign_user);
        assert!(current.ensure_current(&state, "下载收藏夹").is_err());
        state.profile = None;
        assert!(current.ensure_current(&state, "下载收藏夹").is_err());
    }

    #[test]
    fn session_guard_excludes_login_during_commit_and_rejects_a_late_commit() {
        let state = RwLock::new(SessionState::default());
        let profile = GetUserProfileRespData {
            uid: "fixture-uid".into(),
            ..Default::default()
        };
        state
            .write()
            .install_login(None, "fixture", "first".into(), profile.clone())
            .unwrap();
        let batch = state.read().identity().unwrap();
        let commit = batch.guard_current(&state, "下载收藏夹").unwrap();
        assert!(state.try_write().is_none());
        drop(commit);

        state
            .write()
            .install_login(None, "fixture", "second".into(), profile)
            .unwrap();
        assert!(batch.guard_current(&state, "下载收藏夹").is_err());
    }

    #[tokio::test]
    async fn read_auth_failure_refreshes_once_with_the_request_revision() {
        let reads = Cell::new(0);
        let refreshes = Cell::new(0);
        let result = read_with_auth_refresh(
            || {
                let attempt = reads.get();
                reads.set(attempt + 1);
                ready(if attempt == 0 {
                    Err(api_failure_with_revision(
                        StatusCode::UNAUTHORIZED,
                        Some(401),
                        "未登录",
                        Some(7),
                    ))
                } else {
                    assert_eq!(refreshes.get(), 1);
                    Ok("panel")
                })
            },
            |revision| {
                assert_eq!(revision, 7);
                refreshes.set(refreshes.get() + 1);
                ready(Ok(()))
            },
        )
        .await;
        assert_eq!(result.unwrap(), "panel");
        assert_eq!(reads.get(), 2);
    }

    #[tokio::test]
    async fn read_failure_without_auth_or_with_failed_refresh_never_reissues_request() {
        let result = read_with_auth_refresh(
            || ready(Err::<(), _>(anyhow::anyhow!("read failed"))),
            |_| -> std::future::Ready<_> { panic!("non-auth failure must not refresh") },
        )
        .await;
        assert_eq!(result.unwrap_err().to_string(), "read failed");

        let reads = Cell::new(0);
        let result = read_with_auth_refresh(
            || {
                reads.set(reads.get() + 1);
                ready(Err::<(), _>(api_failure_with_revision(
                    StatusCode::UNAUTHORIZED,
                    Some(401),
                    "未登录",
                    Some(7),
                )))
            },
            |_| ready(Err(anyhow::anyhow!("session changed"))),
        )
        .await;
        assert_eq!(result.unwrap_err().to_string(), "session changed");
        assert_eq!(reads.get(), 1);
    }
}
