use std::time::Duration;

use tokio::time::Instant;

const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";
const KITTY_GRAPHICS_APC_START: &[u8] = b"\x1b_G";
/// Once a variable-length terminal control has an unambiguous opener, it is
/// no longer governed by the keyboard `escape-time`. Network and PTY reads
/// can legitimately pause much longer than that (10 ms by default), so use a
/// separate idle budget and move it only when the retained input grows.
const RETAINED_CONTROL_IDLE_TIMEOUT: Duration = Duration::from_secs(8);
const CONSUMED_OSC_PREFIXES: &[&[u8]] = &[
    b"\x1b]4;",
    b"\x1b]10;",
    b"\x1b]11;",
    b"\x1b]12;",
    b"\x1b]52;",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingEscapeKind {
    /// A short keyboard/control prefix. Its deadline starts at the first
    /// ambiguous fragment and must not move as more parameter bytes arrive.
    Ambiguous,
    /// A recognized variable-length control body. Each new fragment moves a
    /// dedicated, realistic idle deadline so a streaming paste, OSC response,
    /// or Kitty APC is never flushed on the much shorter keyboard escape-time.
    Streaming,
}

#[cfg(test)]
pub(super) fn is_pending_escape(input: &[u8]) -> bool {
    pending_escape_kind(input).is_some()
}

fn pending_escape_kind(input: &[u8]) -> Option<PendingEscapeKind> {
    if is_unterminated_consumed_osc(input)
        || input.starts_with(BRACKETED_PASTE_START)
        || input.starts_with(KITTY_GRAPHICS_APC_START)
    {
        return Some(PendingEscapeKind::Streaming);
    }

    if is_ambiguous_escape_prefix(input) {
        return Some(PendingEscapeKind::Ambiguous);
    }

    None
}

/// Retained input that is still ambiguous between a keystroke and the start
/// of a control sequence. Keep this grammar aligned with the decoders that can
/// return `Partial`; complete bracketed-paste/APC/OSC openers are classified as
/// streaming above instead.
fn is_ambiguous_escape_prefix(input: &[u8]) -> bool {
    matches!(input, b"\x1b" | b"\x1bO" | b"\x1b_" | b"\x1b\x1b")
        || is_unterminated_csi_prefix(input)
        || is_partial_x10_mouse(input)
        || is_partial_bracketed_paste_start(input)
        || is_partial_kitty_apc_start(input)
        || is_partial_consumed_osc_prefix(input)
        || is_partial_meta_utf8(input)
}

fn is_unterminated_csi_prefix(input: &[u8]) -> bool {
    input.starts_with(b"\x1b[") && input[2..].iter().all(|byte| (0x20..=0x3f).contains(byte))
}

fn is_partial_x10_mouse(input: &[u8]) -> bool {
    input.starts_with(b"\x1b[M") && input.len() < 6
}

fn is_partial_bracketed_paste_start(input: &[u8]) -> bool {
    !input.is_empty()
        && input.len() < BRACKETED_PASTE_START.len()
        && BRACKETED_PASTE_START.starts_with(input)
}

fn is_partial_kitty_apc_start(input: &[u8]) -> bool {
    !input.is_empty()
        && input.len() < KITTY_GRAPHICS_APC_START.len()
        && KITTY_GRAPHICS_APC_START.starts_with(input)
}

fn is_partial_consumed_osc_prefix(input: &[u8]) -> bool {
    CONSUMED_OSC_PREFIXES
        .iter()
        .any(|prefix| !input.is_empty() && input.len() < prefix.len() && prefix.starts_with(input))
}

fn is_partial_meta_utf8(input: &[u8]) -> bool {
    let Some((&lead, utf8_tail)) = input.get(1).zip(input.get(1..)) else {
        return false;
    };
    if input.first() != Some(&b'\x1b') {
        return false;
    }

    let expected_len = match lead {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => return false,
    };
    // This deliberately mirrors `decode_live_attached_key`: until the
    // expected byte count arrives it reports Partial, even if a continuation
    // byte later proves malformed. At the expected length that decoder can
    // resolve the key or reject it, so the timer grammar stops retaining it.
    utf8_tail.len() < expected_len
}

fn is_unterminated_consumed_osc(input: &[u8]) -> bool {
    CONSUMED_OSC_PREFIXES
        .iter()
        .any(|prefix| input.starts_with(prefix))
}

#[derive(Debug, Default)]
pub(super) struct PendingEscapeFlush {
    deadline: Option<Instant>,
    kind: Option<PendingEscapeKind>,
    streaming_len: Option<usize>,
}

impl PendingEscapeFlush {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn clear(&mut self) {
        self.deadline = None;
        self.kind = None;
        self.streaming_len = None;
    }

    pub(super) fn observe_input_dispatch(
        &mut self,
        retained_before: usize,
        appended: usize,
        retained_after: usize,
    ) {
        // A retained sequence is a continuation only when the decoder kept
        // every previously retained byte and every newly appended byte. Any
        // other result means that it consumed or transformed input, so a
        // non-empty suffix belongs to a new retention lifetime even when its
        // grammar kind, length, and contents happen to match the old one.
        let continued_unchanged = retained_before > 0
            && retained_after > 0
            && retained_after == retained_before.saturating_add(appended);
        if !continued_unchanged {
            self.clear();
        }
    }

    pub(super) fn sync(&mut self, pending_input: &[u8], escape_time: Duration) {
        match pending_escape_kind(pending_input) {
            Some(PendingEscapeKind::Streaming) => {
                // Only input growth moves a streaming deadline. Output/status
                // wakeups must not keep an abandoned control body alive. The
                // stream idle timeout is intentionally independent from the
                // keyboard escape-time, while respecting a larger explicit
                // escape-time configuration.
                if self.kind != Some(PendingEscapeKind::Streaming)
                    || self.streaming_len != Some(pending_input.len())
                {
                    let idle_timeout = std::cmp::max(escape_time, RETAINED_CONTROL_IDLE_TIMEOUT);
                    self.deadline = Some(Instant::now() + idle_timeout);
                    self.streaming_len = Some(pending_input.len());
                }
                self.kind = Some(PendingEscapeKind::Streaming);
            }
            Some(PendingEscapeKind::Ambiguous) => {
                self.streaming_len = None;
                if self.kind != Some(PendingEscapeKind::Ambiguous) || self.deadline.is_none() {
                    self.deadline = Some(Instant::now() + escape_time);
                }
                self.kind = Some(PendingEscapeKind::Ambiguous);
            }
            None => self.clear(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{thread, time::Duration};

    use tokio::time::Instant;

    use super::{is_pending_escape, PendingEscapeFlush, RETAINED_CONTROL_IDLE_TIMEOUT};

    #[test]
    fn every_retained_short_escape_family_arms_without_moving_its_deadline() {
        for input in [
            b"\x1b".as_slice(),
            b"\x1b[".as_slice(),
            b"\x1bO".as_slice(),
            b"\x1b_".as_slice(),
            b"\x1b\x1b".as_slice(),
            b"\x1b[20".as_slice(),
            b"\x1b[12;".as_slice(),
            b"\x1b[<".as_slice(),
            b"\x1b[M!".as_slice(),
            b"\x1b\xe6".as_slice(),
            b"\x1b\xe6\x97".as_slice(),
            b"\x1b\xf0\x9f".as_slice(),
            b"\x1b\xf0\x9f\x92".as_slice(),
        ] {
            assert!(is_pending_escape(input), "{input:?} must be classified");
            let mut flush = PendingEscapeFlush::default();
            flush.sync(input, Duration::from_millis(500));
            assert!(flush.deadline().is_some(), "{input:?} must arm");
        }

        let mut flush = PendingEscapeFlush::default();
        flush.sync(b"\x1b[", Duration::from_millis(500));
        let first = flush.deadline().expect("CSI opener arms");
        flush.sync(b"\x1b[12", Duration::from_millis(1));
        assert_eq!(
            flush.deadline(),
            Some(first),
            "numeric CSI growth must keep the original ambiguity deadline"
        );

        let mut meta_utf8 = PendingEscapeFlush::default();
        meta_utf8.sync(b"\x1b\xf0", Duration::from_millis(500));
        let first = meta_utf8.deadline().expect("Meta-UTF-8 lead arms");
        meta_utf8.sync(b"\x1b\xf0\x9f\x92", Duration::from_millis(1));
        assert_eq!(
            meta_utf8.deadline(),
            Some(first),
            "Meta-UTF-8 growth must stay classified until its expected length"
        );
    }

    #[test]
    fn streaming_escape_bodies_use_a_long_idle_and_rearm_only_on_growth() {
        for (opener, grown) in [
            (b"\x1b]52;".as_slice(), b"\x1b]52;c;AAAA".as_slice()),
            (b"\x1b_G".as_slice(), b"\x1b_Gi=7;AAAA".as_slice()),
            (b"\x1b[200~".as_slice(), b"\x1b[200~slow body".as_slice()),
        ] {
            let mut flush = PendingEscapeFlush::default();
            let before = Instant::now();
            flush.sync(opener, Duration::from_millis(10));
            let armed = flush.deadline().expect("stream opener must arm");
            assert!(
                armed >= before + RETAINED_CONTROL_IDLE_TIMEOUT,
                "{opener:?} must not inherit the 10 ms keyboard escape-time"
            );
            assert!(
                armed <= Instant::now() + RETAINED_CONTROL_IDLE_TIMEOUT,
                "{opener:?} must still expire after the dedicated idle budget"
            );

            flush.sync(grown, Duration::from_millis(10));
            let rearmed = flush.deadline().expect("stream growth must rearm");
            assert!(rearmed >= armed, "{grown:?} must move the idle deadline");

            flush.sync(grown, Duration::from_millis(1));
            assert_eq!(
                flush.deadline(),
                Some(rearmed),
                "unchanged stream must not move its deadline"
            );
        }
    }

    #[test]
    fn validated_paste_and_apc_survive_a_pause_longer_than_escape_time() {
        let escape_time = Duration::from_millis(5);
        let mut paste = PendingEscapeFlush::default();
        let mut apc = PendingEscapeFlush::default();
        paste.sync(b"\x1b[200~slow body", escape_time);
        apc.sync(b"\x1b_Gi=7;slow-body", escape_time);
        let paste_deadline = paste.deadline().expect("paste idle deadline");
        let apc_deadline = apc.deadline().expect("APC idle deadline");

        thread::sleep(Duration::from_millis(15));

        assert!(Instant::now() < paste_deadline);
        assert!(Instant::now() < apc_deadline);
        paste.sync(b"\x1b[200~slow body", escape_time);
        apc.sync(b"\x1b_Gi=7;slow-body", escape_time);
        assert_eq!(paste.deadline(), Some(paste_deadline));
        assert_eq!(apc.deadline(), Some(apc_deadline));
    }

    #[test]
    fn stream_completion_rearms_a_new_ambiguous_suffix_with_escape_time() {
        let mut flush = PendingEscapeFlush::default();
        flush.sync(b"\x1b[200~body", Duration::from_millis(10));
        let streaming_deadline = flush.deadline().expect("paste stream arms");

        let before_escape = Instant::now();
        flush.sync(b"\x1b", Duration::from_millis(10));
        let escape_deadline = flush.deadline().expect("new Escape suffix arms");
        assert!(escape_deadline >= before_escape + Duration::from_millis(10));
        assert!(escape_deadline < streaming_deadline);

        flush.sync(b"\x1b[12", Duration::from_secs(1));
        assert_eq!(
            flush.deadline(),
            Some(escape_deadline),
            "growth of the same keyboard ambiguity keeps its original deadline"
        );

        let before_stream = Instant::now();
        flush.sync(b"\x1b_G", Duration::from_millis(10));
        assert!(
            flush.deadline().expect("APC stream arms")
                >= before_stream + RETAINED_CONTROL_IDLE_TIMEOUT,
            "an ambiguous-to-streaming transition restores the long idle budget"
        );
    }

    #[test]
    fn dispatch_observation_distinguishes_continuation_from_replacement() {
        let mut flush = PendingEscapeFlush::default();
        flush.sync(b"\x1b", Duration::from_secs(1));
        let original_deadline = flush.deadline().expect("Escape arms");

        flush.observe_input_dispatch(1, 2, 3);
        flush.sync(b"\x1b[1", Duration::from_secs(3));
        assert_eq!(
            flush.deadline(),
            Some(original_deadline),
            "retaining the entire old prefix plus every appended byte is a continuation"
        );

        flush.observe_input_dispatch(3, 2, 1);
        assert!(
            flush.deadline().is_none(),
            "consuming input before retaining a suffix starts a new lifetime"
        );
        flush.sync(b"\x1b", Duration::from_secs(3));
        assert!(
            flush.deadline().expect("replacement Escape arms")
                > original_deadline + Duration::from_secs(1),
            "the replacement receives its own deadline"
        );
    }

    #[test]
    fn non_escape_retention_and_complete_sequences_do_not_arm() {
        for input in [
            b"".as_slice(),
            b"plain".as_slice(),
            b"\xe6\x97".as_slice(),
            b"\xf0\x9f\x92".as_slice(),
            b"\x1b\xe6\x97\xa5".as_slice(),
            b"\x1b\xf0\x9f\x92\xa1".as_slice(),
            b"\x1b[A".as_slice(),
            b"\x1b[<a".as_slice(),
        ] {
            let mut flush = PendingEscapeFlush::default();
            flush.sync(input, Duration::from_millis(500));
            assert!(
                flush.deadline().is_none(),
                "{input:?} is not a timed retained escape state"
            );
        }
    }
}
