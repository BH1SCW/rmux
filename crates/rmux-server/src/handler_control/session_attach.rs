use rmux_proto::SessionName;

use super::current_control_queue_identity;
use crate::handler::RequestHandler;

impl RequestHandler {
    pub(in crate::handler) async fn prepare_created_session_control_attach(
        &self,
        requester_pid: u32,
        session_name: &SessionName,
    ) -> bool {
        if let Some(identity) = current_control_queue_identity(requester_pid) {
            let window_id = {
                let state = self.state.lock().await;
                state.sessions.session(session_name).and_then(|session| {
                    session
                        .window_at(session.active_window_index())
                        .map(|window| window.id().as_u32())
                })
            };
            if self
                .attach_control_session_for_queue(identity, session_name, None)
                .await
                .is_err()
            {
                return false;
            }
            if let Some(window_id) = window_id {
                self.send_control_notification_to_queue(
                    identity,
                    format!("%window-add @{window_id}"),
                )
                .await;
            }
            return true;
        }

        if !self.is_control_client(requester_pid).await {
            return false;
        }

        let (session_id, window_id) = {
            let mut state = self.state.lock().await;
            let Some(session) = state.sessions.session_mut(session_name) else {
                return false;
            };
            session.touch_attached();
            (
                session.id(),
                session
                    .window_at(session.active_window_index())
                    .map(|window| window.id().as_u32()),
            )
        };

        if let Some(window_id) = window_id {
            self.send_control_notification_to(requester_pid, format!("%window-add @{window_id}"))
                .await;
        }

        self.set_control_session_identity(requester_pid, session_name.clone(), session_id)
            .await
            .is_ok()
    }
}
