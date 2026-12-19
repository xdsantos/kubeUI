//! Pod logs. Plain text for a snapshot, a line stream for `follow=1`.

use futures::AsyncBufReadExt;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, LogParams};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::client::Cluster;
use crate::error::{Error, Result};

/// Bounds for user-supplied log options.
pub const MAX_TAIL: i64 = 5_000;
pub const DEFAULT_TAIL: i64 = 500;

#[derive(Debug, Clone)]
pub struct LogOptions {
    pub container: Option<String>,
    pub tail: i64,
    pub previous: bool,
    pub timestamps: bool,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self {
            container: None,
            tail: DEFAULT_TAIL,
            previous: false,
            timestamps: false,
        }
    }
}

impl LogOptions {
    /// Clamp `tail` so one request cannot pull an unbounded log.
    pub fn clamped(mut self) -> Self {
        self.tail = self.tail.clamp(1, MAX_TAIL);
        self
    }
}

/// One-shot read: the last `tail` lines as a single string.
pub async fn fetch(cluster: &Cluster, namespace: &str, pod: &str, opts: &LogOptions) -> Result<String> {
    let api: Api<Pod> = Api::namespaced(cluster.client().clone(), namespace);
    let params = LogParams {
        container: opts.container.clone(),
        follow: false,
        previous: opts.previous,
        timestamps: opts.timestamps,
        tail_lines: Some(opts.tail),
        ..Default::default()
    };
    api.logs(pod, &params).await.map_err(Error::from)
}

/// Stream lines until the caller drops the receiver or cancels the token.
///
/// Returns the receiver immediately; the kubelet request happens inside the task
/// so the HTTP handler can start writing SSE headers without waiting.
pub fn stream(
    cluster: &Cluster,
    namespace: &str,
    pod: &str,
    opts: LogOptions,
    cancel: CancellationToken,
) -> mpsc::Receiver<Result<String>> {
    let (tx, rx) = mpsc::channel(256);
    let api: Api<Pod> = Api::namespaced(cluster.client().clone(), namespace);
    let pod = pod.to_string();
    let opts = opts.clamped();

    tokio::spawn(async move {
        let params = LogParams {
            container: opts.container.clone(),
            follow: true,
            previous: opts.previous,
            timestamps: opts.timestamps,
            tail_lines: Some(opts.tail),
            ..Default::default()
        };

        let stream = tokio::select! {
            _ = cancel.cancelled() => return,
            res = api.log_stream(&pod, &params) => match res {
                Ok(s) => s,
                Err(e) => {
                    let _ = tx.send(Err(Error::from(e))).await;
                    return;
                }
            },
        };

        let mut lines = stream.lines();
        use futures::StreamExt;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                next = lines.next() => match next {
                    Some(Ok(line)) => {
                        if tx.send(Ok(line)).await.is_err() {
                            return;
                        }
                    }
                    Some(Err(e)) => {
                        let _ = tx.send(Err(Error::Io(e))).await;
                        return;
                    }
                    None => return,
                },
            }
        }
    });

    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_is_clamped() {
        let opts = LogOptions {
            tail: 10_000,
            ..Default::default()
        }
        .clamped();
        assert_eq!(opts.tail, MAX_TAIL);

        let opts = LogOptions {
            tail: 0,
            ..Default::default()
        }
        .clamped();
        assert_eq!(opts.tail, 1);
    }

    #[test]
    fn defaults_match_contract() {
        let opts = LogOptions::default();
        assert_eq!(opts.tail, DEFAULT_TAIL);
        assert!(!opts.previous);
        assert!(opts.container.is_none());
    }
}
