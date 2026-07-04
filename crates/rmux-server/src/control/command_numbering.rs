#[derive(Debug, Clone, Copy)]
pub(super) struct ControlCommandFrame {
    pub(super) number: u64,
    pub(super) guard_flag: u8,
}

#[derive(Debug)]
pub(super) struct ControlCommandNumbering {
    next_number: u64,
}

impl ControlCommandNumbering {
    pub(super) fn new() -> Self {
        Self { next_number: 1 }
    }

    pub(super) fn initial_frame(&mut self) -> ControlCommandFrame {
        self.next_frame_with_guard_flag(0)
    }

    pub(super) fn next_frame(&mut self) -> ControlCommandFrame {
        self.next_frame_with_guard_flag(1)
    }

    fn next_frame_with_guard_flag(&mut self, guard_flag: u8) -> ControlCommandFrame {
        let number = self.next_number;
        self.next_number = self.next_number.saturating_add(1);
        ControlCommandFrame { number, guard_flag }
    }
}
