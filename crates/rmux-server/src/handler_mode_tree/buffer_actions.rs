use rmux_core::LifecycleEvent;
use rmux_proto::{PasteBufferRequest, Response, RmuxError};

use super::super::RequestHandler;
use super::mode_tree_model::ModeTreeAction;
use super::mode_tree_selection::selected_items;

impl RequestHandler {
    pub(super) async fn perform_buffer_paste(
        &self,
        attach_pid: u32,
        delete_after: bool,
    ) -> Result<(), RmuxError> {
        let mut mode = {
            let active_attach = self.active_attach.lock().await;
            let active = active_attach
                .by_pid
                .get(&attach_pid)
                .ok_or_else(|| RmuxError::Server("attached client disappeared".to_owned()))?;
            active
                .mode_tree
                .clone()
                .ok_or_else(|| RmuxError::Server("mode-tree is not active".to_owned()))?
        };
        let had_tagged_items_before_rebuild = !mode.tagged.is_empty();
        let selected_id_before_rebuild = mode.selected_id.clone();
        let build = self.build_mode_tree(&mut mode, attach_pid).await?;
        if had_tagged_items_before_rebuild && mode.tagged.is_empty() {
            return self.refresh_mode_tree_overlay_if_active(attach_pid).await;
        }
        if mode.tagged.is_empty() {
            match selected_id_before_rebuild {
                Some(selected_id) if build.items.contains_key(&selected_id) => {
                    mode.selected_id = Some(selected_id);
                }
                Some(_) => return self.refresh_mode_tree_overlay_if_active(attach_pid).await,
                None => {}
            }
        }
        let target = self.mode_tree_active_pane(&mode.session_name).await?;
        for item in selected_items(&mode, &build) {
            let ModeTreeAction::Buffer { name, order } = &item.action else {
                continue;
            };
            let response = self
                .handle_paste_buffer_for_order(
                    PasteBufferRequest {
                        name: Some(name.clone()),
                        target: target.clone(),
                        delete_after,
                        separator: None,
                        linefeed: false,
                        raw: false,
                        bracketed: false,
                    },
                    *order,
                )
                .await;
            // This internal ordered-paste entry path uses the otherwise
            // unreachable empty name as its stale-identity sentinel. A stale
            // selection must keep the mode-tree open so the refreshed item can
            // be reviewed explicitly; it must not write or delete anything.
            if matches!(
                &response,
                Response::PasteBuffer(response) if response.buffer_name.is_empty()
            ) {
                return self.refresh_mode_tree_overlay_if_active(attach_pid).await;
            }
            if let Response::Error(error) = response {
                return Err(error.error);
            }
        }
        self.dismiss_mode_tree_with_refresh(attach_pid).await
    }

    pub(super) async fn perform_buffer_delete(&self, attach_pid: u32) -> Result<(), RmuxError> {
        let mut mode = {
            let active_attach = self.active_attach.lock().await;
            let active = active_attach
                .by_pid
                .get(&attach_pid)
                .ok_or_else(|| RmuxError::Server("attached client disappeared".to_owned()))?;
            active
                .mode_tree
                .clone()
                .ok_or_else(|| RmuxError::Server("mode-tree is not active".to_owned()))?
        };
        let had_tagged_items_before_rebuild = !mode.tagged.is_empty();
        let selected_id_before_rebuild = mode.selected_id.clone();
        let build = self.build_mode_tree(&mut mode, attach_pid).await?;
        if had_tagged_items_before_rebuild && mode.tagged.is_empty() {
            return self.refresh_mode_tree_overlay_if_active(attach_pid).await;
        }
        if mode.tagged.is_empty() {
            match selected_id_before_rebuild {
                Some(selected_id) if build.items.contains_key(&selected_id) => {
                    mode.selected_id = Some(selected_id);
                }
                Some(_) => return self.refresh_mode_tree_overlay_if_active(attach_pid).await,
                None => {}
            }
        }
        let actions = selected_items(&mode, &build)
            .into_iter()
            .map(|item| item.action.clone())
            .collect();
        self.perform_buffer_delete_actions(attach_pid, actions)
            .await
    }

    pub(super) async fn perform_buffer_delete_actions(
        &self,
        attach_pid: u32,
        actions: Vec<ModeTreeAction>,
    ) -> Result<(), RmuxError> {
        let deleted = {
            let mut state = self.state.lock().await;
            actions
                .into_iter()
                .filter_map(|action| {
                    let ModeTreeAction::Buffer { name, order } = action else {
                        return None;
                    };
                    state
                        .buffers
                        .delete_if_order_matches(&name, order)
                        .then_some(name)
                })
                .collect::<Vec<_>>()
        };
        for buffer_name in deleted {
            self.emit(LifecycleEvent::PasteBufferDeleted { buffer_name })
                .await;
        }
        self.refresh_mode_tree_overlay_if_active(attach_pid).await
    }
}
