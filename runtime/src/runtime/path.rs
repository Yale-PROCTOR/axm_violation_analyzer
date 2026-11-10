// A Path is a sub-place of a local (or a pointee) by the sequence of field indices that leads to it
// Packed into a u64 so it can cross the hook ABI easily
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Path(u64);

impl Path {
    pub const EMPTY: Path = Path(0);
    pub const MAX_DEPTH: usize = 7;
    pub const VARIANT_BASE: u8 = 128;
    // Sentinel to indicate this place has no deref
    pub const NO_DEREF: u64 = u64::MAX;

    pub fn from_raw(raw: u64) -> Path {
        let len = ((raw & 0xff) as usize).min(Self::MAX_DEPTH);
        Path((raw & Self::mask(len)) & !0xff | len as u64)
    }

    pub fn deref_from_raw(raw: u64) -> Option<Path> {
        if raw == Self::NO_DEREF {
            None
        } else {
            Some(Self::from_raw(raw))
        }
    }

    pub fn len(self) -> usize {
        (self.0 & 0xff) as usize
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn field(self, depth: usize) -> Option<u8> {
        (depth < self.len()).then(|| ((self.0 >> (8 * (depth + 1))) & 0xff) as u8)
    }

    pub fn child(self, idx: u8) -> Option<Path> {
        let len = self.len();
        if len >= Self::MAX_DEPTH || idx == 0xff {
            return None;
        }
        Some(Path((self.0 & !0xff) | (idx as u64) << (8 * (len + 1)) | (len as u64 + 1)))
    }

    pub fn join(self, tail: Path) -> Path {
        let mut out = self;
        for d in 0..tail.len() {
            match out.child(tail.field(d).unwrap()) {
                Some(next) => out = next,
                None => break,
            }
        }
        out
    }

    pub fn is_prefix_of(self, other: Path) -> bool {
        let n = self.len();
        n <= other.len() && (self.0 & Self::mask(n)) >> 8 == (other.0 & Self::mask(n)) >> 8
    }

    pub fn overlaps(self, other: Path) -> bool {
        let n = self.len().min(other.len());
        for d in 0..n {
            let (a, b) = (self.field(d).unwrap(), other.field(d).unwrap());
            if a != b {
                return Self::is_variant_elem(a) && Self::is_variant_elem(b);
            }
        }
        true
    }

    pub fn is_variant_elem(elem: u8) -> bool {
        elem >= Self::VARIANT_BASE
    }

    pub fn suffix_after(self, prefix: Path) -> Path {
        debug_assert!(prefix.is_prefix_of(self));
        let mut out = Path::EMPTY;
        for d in prefix.len()..self.len() {
            out = out.child(self.field(d).unwrap()).unwrap();
        }
        out
    }

    pub fn raw(self) -> u64 {
        self.0
    }

    fn mask(n: usize) -> u64 {
        if n >= 7 {
            u64::MAX
        } else {
            (1u64 << (8 * (n + 1))) - 1
        }
    }
}
