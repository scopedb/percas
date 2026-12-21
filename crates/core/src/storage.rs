// Copyright 2025 ScopeDB <contact@scopedb.io>
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use crate::Cache2Engine;

#[derive(Debug)]
pub enum StorageError {
    Cache2(cache2::Error),
    InvalidConfig(String),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cache2(err) => write!(f, "cache2: {err}"),
            Self::InvalidConfig(err) => write!(f, "invalid storage configuration: {err}"),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Cache2(err) => Some(err),
            _ => None,
        }
    }
}

impl From<cache2::Error> for StorageError {
    fn from(err: cache2::Error) -> Self {
        Self::Cache2(err)
    }
}

impl StorageError {
    pub fn is_overloaded(&self) -> bool {
        matches!(self, Self::Cache2(err) if err.kind() == cache2::ErrorKind::Overloaded)
    }

    pub fn is_invalid_input(&self) -> bool {
        matches!(self, Self::Cache2(err) if err.kind() == cache2::ErrorKind::InvalidInput)
    }
}

#[derive(Debug, Default)]
pub struct StorageStatistics {
    pub disk_read_bytes: u64,
    pub disk_write_bytes: u64,
    pub disk_read_ios: u64,
    pub disk_write_ios: u64,
}

/// Common storage interface used by the server and telemetry.
pub type StorageEngine = Cache2Engine;

#[cfg(test)]
mod tests {
    use bytesize::ByteSize;

    use super::*;
    use crate::StorageConfig;

    fn config(dir: &std::path::Path) -> StorageConfig {
        StorageConfig {
            cache2: None,
            data_dir: dir.to_path_buf(),
            disk_capacity: Some(ByteSize::mib(256).into()),
            memory_capacity: ByteSize::gib(1).into(),
        }
    }

    #[test]
    fn cache2_supports_cache_operations() {
        let rt = crate::make_runtime("storage_test", "storage_test", 2);
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let config = config(dir.path());
            let engine = StorageEngine::try_new(&rt, &config).await.unwrap();
            assert_eq!(engine.get(b"missing").await.unwrap(), None);
            engine.put(b"key", b"value").unwrap();
            assert_eq!(
                engine.get(b"key").await.unwrap().as_deref(),
                Some(b"value".as_slice())
            );
            engine.put(b"key", b"updated").unwrap();
            assert_eq!(
                engine.get(b"key").await.unwrap().as_deref(),
                Some(b"updated".as_slice())
            );
            engine.delete(b"key").unwrap();
            assert_eq!(engine.get(b"key").await.unwrap(), None);
            assert!(engine.capacity() <= config.disk_budget());
            engine.statistics().unwrap();
            engine.close().await.unwrap();
        });
    }

    #[test]
    fn cache2_recovers_only_after_warm_close() {
        let rt = crate::make_runtime("recovery_test", "recovery_test", 2);
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let config = config(dir.path());
            let engine = StorageEngine::try_new(&rt, &config).await.unwrap();
            engine.put(b"kept", b"value").unwrap();
            engine.put(b"deleted", b"value").unwrap();
            engine.close().await.unwrap();
            drop(engine);
            let engine = StorageEngine::try_new(&rt, &config).await.unwrap();
            assert_eq!(
                engine.get(b"kept").await.unwrap().as_deref(),
                Some(b"value".as_slice())
            );
            let stats = engine.statistics().unwrap();
            assert!(stats.disk_read_bytes > 0);
            assert!(stats.disk_read_ios > 0);
            // Delete after publication: cache2 permits stale hits from writes
            // still in flight when a best-effort delete is performed.
            engine.delete(b"deleted").unwrap();
            engine.close().await.unwrap();
            drop(engine);
            let engine = StorageEngine::try_new(&rt, &config).await.unwrap();
            assert_eq!(engine.get(b"deleted").await.unwrap(), None);
            drop(engine);
            let engine = StorageEngine::try_new(&rt, &config).await.unwrap();
            assert_eq!(engine.get(b"kept").await.unwrap(), None);
            engine.close().await.unwrap();
        });
    }

    #[test]
    fn cache2_rejects_invalid_inputs_and_budgets() {
        let rt = crate::make_runtime("validation_test", "validation_test", 2);
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut config = config(dir.path());
            config.disk_capacity = Some(ByteSize::mib(1).into());
            assert!(StorageEngine::try_new(&rt, &config).await.is_err());
            config.disk_capacity = Some(ByteSize::mib(256).into());
            config.memory_capacity = ByteSize::mib(1).into();
            assert!(StorageEngine::try_new(&rt, &config).await.is_err());
            config.memory_capacity = ByteSize::gib(1).into();
            let engine = StorageEngine::try_new(&rt, &config).await.unwrap();
            assert!(
                engine
                    .put(&vec![b'x'; 4097], b"value")
                    .unwrap_err()
                    .is_invalid_input()
            );
            engine.close().await.unwrap();
            assert!(engine.put(b"closed", b"value").is_err());
        });
    }
}
