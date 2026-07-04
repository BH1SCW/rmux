#[derive(Debug, Clone, Copy)]
pub(super) struct ControlCommandFrame {
    pub(super) number: u64,
    pub(super) guard_flag: u8,
}

#[derive(Debug)]
pub(super) struct ControlCommandNumbering {
    next_number: u64,
    first_command: bool,
}

impl ControlCommandNumbering {
    pub(super) fn new() -> Self {
        Self {
            next_number: 1,
            first_command: true,
        }
    }

    pub(super) fn next_frame(&mut self) -> ControlCommandFrame {
        let guard_flag = if self.first_command { 0 } else { 1 };
        self.first_command = false;
        let number = self.next_number;
        self.next_number = self.next_number.saturating_add(1);
        ControlCommandFrame { number, guard_flag }
    }
}
