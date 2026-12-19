// ARMv7-M DHCSR status: S_RESET_ST is sticky and cleared by a read; S_HALT alone
// can be the *old* halt if read too early after requesting reset.
pub(crate) const S_RESET_ST: u32 = 1 << 25;
pub(crate) const S_HALT: u32 = 1 << 17;

#[derive(Default)]
pub(crate) struct ResetLatch {
    pub(crate) seen_reset: bool,
}

impl ResetLatch {
    pub(crate) fn observe(&mut self, dhcsr: u32) -> bool {
        if dhcsr & S_RESET_ST != 0 {
            self.seen_reset = true;
            return false;
        }
        self.seen_reset && (dhcsr & S_HALT != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_halt_is_not_a_reset() {
        let mut latch = ResetLatch::default();
        for bits in [S_HALT, S_HALT, 0, S_HALT] {
            assert!(!latch.observe(bits));
        }
        assert!(!latch.seen_reset);
    }
    #[test]
    fn waits_for_new_reset_and_subsequent_halt() {
        let mut latch = ResetLatch::default();
        assert!(!latch.observe(S_HALT));
        assert!(!latch.observe(S_RESET_ST | S_HALT));
        assert!(latch.seen_reset);
        assert!(!latch.observe(0));
        assert!(latch.observe(S_HALT));
    }
}
