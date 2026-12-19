// Configuration store — persists and retrieves settings.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::RwLock;

#[derive(Debug, Default)]
pub struct ConfigStore {
    inner: RwLock<HashMap<String, String>>,
}

impl ConfigStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.inner.read().unwrap().get(key).cloned()
    }

    pub fn set(&self, key: String, value: String) {
        self.inner.write().unwrap().insert(key, value);
    }
}
