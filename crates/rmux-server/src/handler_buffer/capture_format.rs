use rmux_core::GridRenderOptions;
use rmux_proto::OptionName;

pub(super) fn apply_capture_format_flags(
    content: &mut Vec<u8>,
    request: &rmux_proto::CapturePaneRequest,
) {
    if request.hyperlinks {
        content.clear();
        return;
    }
    if !request.line_numbers && !request.include_format {
        return;
    }

    let mut formatted = Vec::new();
    let start = request.start.unwrap_or(0);
    let mut lines = content.split(|byte| *byte == b'\n').collect::<Vec<_>>();
    if content.ends_with(b"\n") && lines.last().is_some_and(|line| line.is_empty()) {
        let _ = lines.pop();
    }
    for (index, line) in lines.into_iter().enumerate() {
        if index > 0 {
            formatted.push(b'\n');
        }
        if request.line_numbers {
            let line_number = start + i64::try_from(index).unwrap_or(i64::MAX);
            formatted.extend_from_slice(line_number.to_string().as_bytes());
            formatted.push(b' ');
        }
        if request.include_format {
            formatted.extend_from_slice(b"- ");
        }
        formatted.extend_from_slice(line);
    }
    *content = formatted;
}

pub(super) fn capture_render_options(
    request: &rmux_proto::CapturePaneRequest,
) -> GridRenderOptions {
    let join_wrapped = request.join_wrapped;
    GridRenderOptions {
        join_wrapped,
        with_sequences: request.escape_ansi,
        escape_sequences: request.escape_sequences,
        include_empty_cells: !join_wrapped && !request.preserve_trailing_spaces,
        use_tmux_cell_capacity: request.do_not_trim_spaces,
        trim_spaces: !join_wrapped && !request.do_not_trim_spaces,
    }
}

pub(super) fn parse_buffer_limit(state: &crate::pane_terminals::HandlerState) -> usize {
    state
        .options
        .resolve(None, OptionName::BufferLimit)
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(50)
}
