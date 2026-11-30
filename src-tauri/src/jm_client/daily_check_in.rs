use std::future::Future;

use crate::responses::DailyCheckInResultRespData;
use crate::types::{DailyCheckInOutcome, DailyCheckInState};

pub(super) async fn reconcile_daily_check_in(
    signed_days_before: i64,
    submit_once: impl Future<Output = anyhow::Result<DailyCheckInResultRespData>>,
    read: impl Future<Output = anyhow::Result<DailyCheckInState>>,
) -> anyhow::Result<DailyCheckInOutcome> {
    let submitted = submit_once.await;
    let state = match read.await {
        Ok(state) => state,
        Err(read_error) => {
            if let Err(write_error) = submitted {
                tracing::warn!(error = %format_args!("{write_error:#}"), "签到提交响应未能确认");
            }
            return Err(read_error.context("签到结果未知，请刷新签到状态后确认"));
        }
    };
    let just_signed = state.signed_days > signed_days_before;
    let server_message = match submitted {
        Ok(response) => response.msg,
        Err(error) if just_signed => {
            tracing::warn!(error = %format_args!("{error:#}"), "签到提交响应异常，已通过面板确认");
            String::new()
        }
        Err(error) => return Err(error.context("面板尚未确认签到成功，请刷新后确认")),
    };
    let message = if !server_message.trim().is_empty() {
        server_message
    } else if just_signed {
        "签到成功".into()
    } else {
        "今日已签到".into()
    };
    Ok(DailyCheckInOutcome {
        just_signed,
        message,
        state,
    })
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, future::ready};

    use super::*;

    #[tokio::test]
    async fn ambiguous_daily_check_in_reads_the_panel_after_exactly_one_submission() {
        for signed_days in [2, 3] {
            let submissions = Cell::new(0);
            let result = reconcile_daily_check_in(
                2,
                async {
                    submissions.set(submissions.get() + 1);
                    Err(anyhow::anyhow!("response interrupted"))
                },
                async {
                    assert_eq!(submissions.get(), 1);
                    Ok(DailyCheckInState {
                        signed_days,
                        ..Default::default()
                    })
                },
            )
            .await;
            assert_eq!(submissions.get(), 1);
            if signed_days == 3 {
                assert!(result.unwrap().just_signed);
            } else {
                assert!(result.unwrap_err().to_string().contains("尚未确认"));
            }
        }
    }

    #[tokio::test]
    async fn successful_daily_check_in_response_without_readback_leaves_result_unknown() {
        let result = reconcile_daily_check_in(
            2,
            ready(Ok(DailyCheckInResultRespData {
                msg: "服务端提示".into(),
            })),
            ready(Err(anyhow::anyhow!("panel unavailable"))),
        )
        .await;
        let error = result.unwrap_err();
        assert!(error.to_string().contains("结果未知"));
        assert!(format!("{error:#}").contains("panel unavailable"));
    }
}
