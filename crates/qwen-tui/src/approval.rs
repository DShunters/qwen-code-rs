//! Interactive approval channel and fail-closed approver.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use qwen_permissions::{ApprovalHandler, PermissionDecision, PermissionRequest};
use tokio::sync::{mpsc, oneshot};

/// The user's answer to an approval prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalResponse {
    /// Allow or deny the requested action.
    pub decision: PermissionDecision,
    /// Remember this tool for the rest of the session.
    pub remember_tool: bool,
}

/// A pending permission request routed to the TUI.
#[derive(Debug)]
pub struct ApprovalPrompt {
    request: PermissionRequest,
    responder: Option<oneshot::Sender<ApprovalResponse>>,
}

impl ApprovalPrompt {
    /// Returns the permission request being asked about.
    pub const fn request(&self) -> &PermissionRequest {
        &self.request
    }

    /// Sends the response back to the waiting tool call.
    ///
    /// Returns false when the turn was cancelled and the receiver was dropped.
    pub fn respond(&mut self, response: ApprovalResponse) -> bool {
        let Some(responder) = self.responder.take() else {
            return false;
        };
        responder.send(response).is_ok()
    }
}

/// Receiving end of the approval channel.
pub type ApprovalReceiver = mpsc::Receiver<ApprovalPrompt>;

/// Channel-backed approval handler used by the rich TUI.
#[derive(Debug)]
pub struct ChannelApprover {
    sender: mpsc::Sender<ApprovalPrompt>,
    session_allowed: Mutex<HashSet<String>>,
}

/// Creates an approval channel sized for queued tool requests.
pub fn approval_channel(capacity: usize) -> (Arc<ChannelApprover>, ApprovalReceiver) {
    let (sender, receiver) = mpsc::channel(capacity.max(1));
    (
        Arc::new(ChannelApprover {
            sender,
            session_allowed: Mutex::new(HashSet::new()),
        }),
        receiver,
    )
}

#[async_trait]
impl ApprovalHandler for ChannelApprover {
    async fn approve(&self, request: &PermissionRequest) -> PermissionDecision {
        if self.session_allowed.lock().contains(&request.tool) {
            return PermissionDecision::Allow;
        }
        let (responder, response_rx) = oneshot::channel();
        let prompt = ApprovalPrompt {
            request: request.clone(),
            responder: Some(responder),
        };
        if self.sender.send(prompt).await.is_err() {
            return PermissionDecision::deny("approval channel closed before prompting user");
        }
        match response_rx.await {
            Ok(response) => {
                if response.remember_tool && response.decision.is_allowed() {
                    self.session_allowed.lock().insert(request.tool.clone());
                }
                response.decision
            }
            Err(_) => PermissionDecision::deny("approval request was cancelled"),
        }
    }
}

/// Builds a prompt without a live responder for rendering tests.
#[cfg(test)]
pub(crate) fn test_prompt(
    tool: &str,
    risk: qwen_permissions::Risk,
    action: &str,
) -> ApprovalPrompt {
    ApprovalPrompt {
        request: PermissionRequest {
            tool: tool.to_string(),
            risk,
            action: action.to_string(),
            target: None,
        },
        responder: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qwen_permissions::Risk;

    fn request(tool: &str) -> PermissionRequest {
        PermissionRequest {
            tool: tool.to_string(),
            risk: Risk::Mutating,
            action: "write file".to_string(),
            target: None,
        }
    }

    #[tokio::test]
    async fn allow_once_does_not_remember_tool() {
        let (approver, mut receiver) = approval_channel(1);
        let request = request("write_file");
        let first = tokio::spawn({
            let approver = Arc::clone(&approver);
            let request = request.clone();
            async move { approver.approve(&request).await }
        });
        let mut prompt = receiver.recv().await.expect("prompt");
        assert_eq!(prompt.request().tool, "write_file");
        assert!(prompt.respond(ApprovalResponse {
            decision: PermissionDecision::Allow,
            remember_tool: false,
        }));
        assert!(first.await.expect("join").is_allowed());

        let second = tokio::spawn({
            let approver = Arc::clone(&approver);
            async move { approver.approve(&request).await }
        });
        let mut prompt = receiver.recv().await.expect("second prompt");
        assert!(prompt.respond(ApprovalResponse {
            decision: PermissionDecision::deny("no"),
            remember_tool: false,
        }));
        assert!(!second.await.expect("join").is_allowed());
    }

    #[tokio::test]
    async fn allow_session_auto_allows_same_tool() {
        let (approver, mut receiver) = approval_channel(1);
        let request = request("edit");
        let first = tokio::spawn({
            let approver = Arc::clone(&approver);
            let request = request.clone();
            async move { approver.approve(&request).await }
        });
        let mut prompt = receiver.recv().await.expect("prompt");
        assert!(prompt.respond(ApprovalResponse {
            decision: PermissionDecision::Allow,
            remember_tool: true,
        }));
        assert!(first.await.expect("join").is_allowed());
        assert!(approver.approve(&request).await.is_allowed());
    }

    #[tokio::test]
    async fn dropped_or_closed_channel_fails_closed() {
        let (approver, mut receiver) = approval_channel(1);
        let request = request("shell");
        let pending = tokio::spawn({
            let approver = Arc::clone(&approver);
            let request = request.clone();
            async move { approver.approve(&request).await }
        });
        let prompt = receiver.recv().await.expect("prompt");
        drop(prompt);
        assert!(!pending.await.expect("join").is_allowed());

        drop(receiver);
        let denied = approver.approve(&request).await;
        assert!(!denied.is_allowed());
    }
}
