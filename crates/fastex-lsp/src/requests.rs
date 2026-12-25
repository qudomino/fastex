//! The requests of the client that wait for an answer.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};

use crossbeam_channel::Receiver;
use lsp_server::{ErrorCode, Message, Notification, RequestId, Response};
use lsp_types::notification::{Cancel, Notification as _};
use lsp_types::{CancelParams, NumberOrString};

/// The requests that were read and have neither had their turn nor been cancelled.
#[derive(Clone, Default)]
pub(crate) struct Waiting(Arc<Mutex<HashSet<RequestId>>>);

impl Waiting {
    /// Reads `messages` on a thread of its own as soon as they come, so that a cancellation
    /// is known before the request it is for has its turn. Gives them on in order.
    pub fn read_ahead(&self, messages: Receiver<Message>) -> Receiver<Message> {
        let waiting = self.clone();
        let (sender, read) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("fastex-read".to_string())
            .spawn(move || {
                for message in messages {
                    if let Message::Request(request) = &message {
                        waiting.lock().insert(request.id.clone());
                    }
                    if let Message::Notification(notification) = &message
                        && let Some(id) = cancelled_by(notification)
                    {
                        waiting.lock().remove(&id);
                    }
                    if sender.send(message).is_err() {
                        return;
                    }
                }
            })
            .expect("cannot start the thread that reads ahead");
        read
    }

    /// Gives the request `id` its turn, or its answer if it was cancelled.
    pub fn take(&self, id: &RequestId) -> Result<(), Response> {
        if self.lock().remove(id) {
            return Ok(());
        }
        Err(cancelled(id.clone()))
    }

    fn lock(&self) -> MutexGuard<'_, HashSet<RequestId>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The answer to a request that was cancelled.
pub(crate) fn cancelled(id: RequestId) -> Response {
    Response::new_err(id, ErrorCode::RequestCanceled as i32, "the client cancelled the request".to_string())
}

pub(crate) fn cancelled_by(notification: &Notification) -> Option<RequestId> {
    if notification.method != Cancel::METHOD {
        return None;
    }
    let params: CancelParams = serde_json::from_value(notification.params.clone()).ok()?;
    Some(match params.id {
        NumberOrString::Number(id) => id.into(),
        NumberOrString::String(id) => id.into(),
    })
}
