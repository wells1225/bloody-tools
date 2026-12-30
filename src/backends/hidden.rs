use std::collections::BTreeMap;

/// Text that may hold a key. It has no Debug, Display, Serialize or Clone on purpose.
pub(super) struct Hidden(String);

impl Hidden {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn same(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

/// Environment values for one server, by name.
pub(super) type Overlay = BTreeMap<String, Hidden>;
