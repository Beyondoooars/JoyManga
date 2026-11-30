use std::future::Future;

use anyhow::{anyhow, ensure, Context};
use reqwest::StatusCode;

use super::{is_authentication_error, request_login_revision, ApiFailure};

#[derive(serde::Deserialize)]
pub(super) struct FavoriteStatus {
    id: i64,
    is_favorite: bool,
}

impl FavoriteStatus {
    pub(super) fn confirmed_for(self, aid: i64) -> anyhow::Result<bool> {
        ensure!(self.id == aid, "收藏状态响应的作品编号与请求不一致");
        Ok(self.is_favorite)
    }
}

pub(super) fn can_failover_favorite_write(error: &anyhow::Error) -> bool {
    // 建连失败和线路明确拒绝 POST 时，可以确认该线路未执行收藏写入。
    error.chain().any(|cause| {
        if let Some(failure) = cause.downcast_ref::<ApiFailure>() {
            return failure.status == StatusCode::METHOD_NOT_ALLOWED
                && failure.unavailable
                && !failure.authentication;
        }
        cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_connect)
            || cause
                .downcast_ref::<reqwest_middleware::Error>()
                .and_then(crate::errors::reqwest_error_in_middleware)
                .is_some_and(reqwest::Error::is_connect)
    })
}

/// 返回已核实的状态及目标未达成时需向调用方报告的错误。
pub(super) async fn reconcile_favorite_write<Verify>(
    desired: bool,
    written: anyhow::Result<bool>,
    verify: impl FnOnce(Option<u64>) -> Verify,
) -> anyhow::Result<(bool, Option<anyhow::Error>)>
where
    Verify: Future<Output = anyhow::Result<bool>>,
{
    let error = match written {
        Ok(actual) if actual == desired => return Ok((actual, None)),
        Ok(_) => anyhow!("服务端返回的收藏状态与目标不一致"),
        Err(error) => error,
    };
    let revision = if is_authentication_error(&error) {
        Some(request_login_revision(&error).context("认证失败缺少请求登录代际")?)
    } else {
        None
    };
    match verify(revision).await {
        Ok(actual) if actual == desired => Ok((actual, None)),
        Ok(actual) => Ok((
            actual,
            Some(error.context("已核对云端状态，收藏目标尚未达成")),
        )),
        Err(read_error) => {
            tracing::warn!(error = %read_error, "回查云端收藏状态失败");
            Err(error.context("收藏结果未知，请刷新状态后确认"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use parking_lot::RwLock;

    use super::*;
    use crate::jm_client::{
        api_failure_with_revision, is_route_unreachable, CandidateFailover, SessionIdentity,
        SessionState,
    };
    use crate::responses::GetUserProfileRespData;

    #[test]
    fn favorite_status_requires_explicit_fields_and_the_requested_comic() {
        for incomplete in [
            r#"{"id":7}"#,
            r#"{"is_favorite":false}"#,
            r#"{"id":7,"is_favorite":null}"#,
        ] {
            assert!(serde_json::from_str::<FavoriteStatus>(incomplete).is_err());
        }
        let wrong =
            serde_json::from_str::<FavoriteStatus>(r#"{"id":8,"is_favorite":false}"#).unwrap();
        assert!(wrong.confirmed_for(7).is_err());

        let valid =
            serde_json::from_str::<FavoriteStatus>(r#"{"id":7,"is_favorite":false}"#).unwrap();
        assert!(!valid.confirmed_for(7).unwrap());
    }

    fn login(
        state: &RwLock<SessionState>,
        refresh: Option<&SessionIdentity>,
        uid: &str,
        token: &str,
    ) {
        let profile = GetUserProfileRespData {
            uid: uid.into(),
            ..Default::default()
        };
        state
            .write()
            .install_login(refresh, uid, token.into(), profile)
            .unwrap();
    }

    fn inactive_route() -> anyhow::Error {
        api_failure_with_revision(
            StatusCode::METHOD_NOT_ALLOWED,
            None,
            "method not allowed",
            Some(1),
        )
    }

    #[tokio::test]
    async fn switched_account_or_same_uid_relogin_cannot_replay_favorite_on_next_route() {
        for next_uid in ["B", "A"] {
            let state = RwLock::new(SessionState::default());
            login(&state, None, "A", "fixture-A");
            let identity = state.read().identity().unwrap();
            let sent = RefCell::new(Vec::new());
            let send = |route| {
                let (_, token) = state
                    .read()
                    .request_credentials(Some(&identity), "收藏/取消收藏")?;
                sent.borrow_mut().push((route, token));
                Err::<bool, _>(inactive_route())
            };
            let first = send("first").unwrap_err();
            assert!(is_route_unreachable(&first));
            assert!(CandidateFailover::FavoriteWrite.allows(&first));

            tokio::task::yield_now().await;
            login(&state, None, next_uid, "fixture-new-session");
            assert!(send("next").unwrap_err().to_string().contains("账号已改变"));
            assert_eq!(sent.into_inner(), [("first", "fixture-A".into())]);
        }
    }

    #[tokio::test]
    async fn same_identity_can_use_next_route_with_its_refreshed_credentials() {
        let state = RwLock::new(SessionState::default());
        login(&state, None, "A", "fixture-A");
        let identity = state.read().identity().unwrap();
        let mut sent = Vec::new();
        let mut transport = |available| {
            let (_, token) = state
                .read()
                .request_credentials(Some(&identity), "收藏/取消收藏")?;
            sent.push(token);
            if available {
                Ok(true)
            } else {
                Err(inactive_route())
            }
        };
        let first = transport(false).unwrap_err();
        assert!(CandidateFailover::FavoriteWrite.allows(&first));
        login(&state, Some(&identity), "A", "fixture-A-refreshed");
        let reply = transport(true);
        let (actual, error) = reconcile_favorite_write(true, reply, |_| async {
            panic!("已确认成功无需回查")
        })
        .await
        .unwrap();
        assert!(actual && error.is_none());
        assert_eq!(sent, ["fixture-A", "fixture-A-refreshed"]);
    }

    #[tokio::test]
    async fn ambiguous_or_unauthenticated_post_uses_readback_without_replaying_toggle() {
        let ambiguous =
            api_failure_with_revision(StatusCode::BAD_GATEWAY, None, "gateway", Some(1));
        let authentication =
            api_failure_with_revision(StatusCode::UNAUTHORIZED, Some(401), "未登录", Some(1));
        for (error, expected_refresh) in [(ambiguous, None), (authentication, Some(1))] {
            assert!(!CandidateFailover::FavoriteWrite.allows(&error));
            let operations = RefCell::new(vec!["POST"]);
            let trace = &operations;
            let (actual, failure) =
                reconcile_favorite_write(true, Err(error), |refresh| async move {
                    assert_eq!(refresh, expected_refresh);
                    trace.borrow_mut().push("GET");
                    Ok(expected_refresh.is_none())
                })
                .await
                .unwrap();
            assert_eq!(actual, expected_refresh.is_none());
            assert_eq!(failure.is_some(), expected_refresh.is_some());
            assert_eq!(operations.into_inner(), ["POST", "GET"]);
        }
    }

    #[tokio::test]
    async fn stale_favorite_cannot_refresh_or_read_back_with_the_new_session() {
        for (status, next_uid) in [
            (StatusCode::UNAUTHORIZED, "B"),
            (StatusCode::BAD_GATEWAY, "A"),
        ] {
            let state = RwLock::new(SessionState::default());
            login(&state, None, "A", "fixture-A");
            let identity = state.read().identity().unwrap();
            let (revision, token) = state
                .read()
                .request_credentials(Some(&identity), "收藏/取消收藏")
                .unwrap();
            let sent = RefCell::new(vec![("POST", token)]);
            let trace = &sent;
            let session = &state;
            let operation_identity = &identity;
            let response =
                api_failure_with_revision(status, None, "fixture response", Some(revision));
            let result = reconcile_favorite_write(true, Err(response), |refresh| async move {
                tokio::task::yield_now().await;
                login(session, None, next_uid, "fixture-new-session");
                let action = if refresh.is_some() {
                    "会话刷新"
                } else {
                    "获取漫画"
                };
                let (_, token) = session
                    .read()
                    .request_credentials(Some(operation_identity), action)?;
                trace.borrow_mut().push((action, token));
                Ok(true)
            })
            .await;
            assert!(result.unwrap_err().to_string().contains("收藏结果未知"));
            assert_eq!(sent.into_inner(), [("POST", "fixture-A".into())]);
        }
    }
}
