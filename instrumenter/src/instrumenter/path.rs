//! Instrumenter side of the field-path encoding

pub(super) const MAX_DEPTH: usize = 7;
pub(super) const VARIANT_BASE: u8 = 128;
pub(super) const NO_DEREF: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PathBuilder {
    len: u8,
    fields: [u8; MAX_DEPTH],
    saturated: bool,
}

impl PathBuilder {
    pub(super) const EMPTY: Self = Self { len: 0, fields: [0; MAX_DEPTH], saturated: false };

    pub(super) fn push(&mut self, idx: u32) {
        if self.saturated {
            return;
        }
        if idx >= VARIANT_BASE as u32 || self.len as usize == MAX_DEPTH {
            self.saturated = true;
            return;
        }
        self.fields[self.len as usize] = idx as u8;
        self.len += 1;
    }

    pub(super) fn push_variant(&mut self, variant: u32) {
        if self.saturated {
            return;
        }
        if variant >= (0xff - VARIANT_BASE) as u32 || self.len as usize == MAX_DEPTH {
            self.saturated = true;
            return;
        }
        self.fields[self.len as usize] = VARIANT_BASE + variant as u8;
        self.len += 1;
    }

    pub(super) fn saturate(&mut self) {
        self.saturated = true;
    }

    pub(super) fn is_saturated(&self) -> bool {
        self.saturated
    }

    pub(super) fn pack(&self) -> u64 {
        let mut raw = self.len as u64;
        for i in 0..self.len as usize {
            raw |= (self.fields[i] as u64) << (8 * (i + 1));
        }
        raw
    }
}
