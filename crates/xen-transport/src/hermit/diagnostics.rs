//! Observe native calls after they release kernel locks. Formatting borrows only
//! diagnostic labels; logging cannot change a return code or replay an effect.

use core::fmt;

/// Preserve the native result while recording failures and unusually slow calls.
/// Expected absence/backpressure remains silent, apart from a slow-call warning.
/// No buffers, XenStore values, grant coordinates or packet contents are logged.
pub(super) fn call<T: Copy + Into<i64>>(
    operation: &'static str,
    context: fmt::Arguments<'_>,
    deadline: Option<u64>,
    expected: Option<i32>,
    invoke: impl FnOnce() -> T,
) -> T {
    let started = super::endpoint::now_ns();
    let result = invoke();
    let finished = super::endpoint::now_ns();
    let code = result.into();
    let elapsed = finished.saturating_sub(started);
    let budget = deadline.map(|deadline| deadline.saturating_sub(started));
    let level = if code < 0 && Some(code) != expected.map(i64::from) {
        Some(log::Level::Error)
    } else if elapsed >= 100_000_000 {
        Some(log::Level::Warn)
    } else {
        None
    };

    if let Some(level) = level {
        log::log!(
            target: "xen_transport::native",
            level,
            "operation={operation} {context} native_code={code} elapsed_ns={elapsed} budget_ns={budget:?} deadline_ns={deadline:?}"
        );
    }

    result
}
