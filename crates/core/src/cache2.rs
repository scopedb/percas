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

use cache2::Cache;
use cache2::CacheConfig;
use cache2::IoEngineOptions;
use cache2::PosixIoOptions;
use cache2::RuntimeOptions;
use cache2::StorageOptions;

use crate::Runtime;
use crate::StorageConfig;
use crate::StorageError;
use crate::StorageStatistics;

const MIB: u64 = 1 << 20;

impl StorageConfig {
    pub fn disk_budget(&self) -> u64 {
        self.disk_capacity.as_ref().map_or_else(
            || crate::resources::disk_capacity(&self.data_dir).as_u64(),
            |size| size.as_u64(),
        )
    }

    /// Share the same worker bound between the runtime and the POSIX pools.
    pub fn io_threads(&self) -> usize {
        self.workers(crate::num_cpus().get())
    }

    fn workers(&self, cpus: usize) -> usize {
        cpus.min((self.memory_capacity.as_u64() / (128 * MIB)).clamp(1, 32) as usize)
    }
}

/// A bounded RAM and disk cache hosted on the dedicated I/O runtime.
pub struct Cache2Engine {
    inner: Cache,
    capacity: u64,
}

impl Cache2Engine {
    pub async fn try_new(rt: &Runtime, config: &StorageConfig) -> Result<Self, StorageError> {
        let cache_config = Self::configuration(config)?;
        let capacity = cache_config.storage().peak_disk_bytes();
        let runtime = cache_config.runtime();
        log::info!(
            "cache2 disk_peak={} region={} managed_memory={} l1={} append_shards={} l1_shards={} io={:?}",
            capacity,
            cache_config.storage().region_size_bytes(),
            runtime.managed_memory_limit_bytes,
            runtime.l1_capacity_bytes,
            runtime.append_shards,
            runtime.l1_shards,
            runtime.io_engine
        );
        std::fs::create_dir_all(&config.data_dir).map_err(|err| {
            StorageError::InvalidConfig(format!("failed to create data directory: {err}"))
        })?;
        let inner = Cache::open_with_handle(
            config.data_dir.join("cache2.data"),
            cache_config,
            rt.handle(),
        )
        .await?;
        log::info!(
            "cache2 opened with startup mode: {:?}",
            inner.startup_mode()
        );
        Ok(Self { inner, capacity })
    }

    fn configuration(config: &StorageConfig) -> Result<CacheConfig, StorageError> {
        Self::fit(config, config.io_threads(), config.disk_budget())
    }

    fn fit(
        config: &StorageConfig,
        workers: usize,
        budget: u64,
    ) -> Result<CacheConfig, StorageError> {
        let options = config.cache2.clone().unwrap_or_default();
        let memory = config.memory_capacity.as_u64();
        // A single writer, reclaimer and reader already need four regions
        // of RAM. Limit the automatic size on small hosts as well as small disks.
        let region_size = options.region_size.map_or_else(
            || (budget / 128).min(memory / 16).clamp(4 * MIB, 32 * MIB) / 4096 * 4096,
            |size| size.as_u64(),
        );
        if region_size == 0 {
            return Err(StorageError::InvalidConfig(
                "cache2 region size must be positive".into(),
            ));
        }
        let mut runtime = RuntimeOptions::default();
        runtime.managed_memory_limit_bytes =
            usize::try_from(memory).map_err(|err| StorageError::InvalidConfig(err.to_string()))?;
        runtime.stats.activity_counters = true;
        // Each append path owns two region buffers. Keep their combined size
        // within a quarter of the memory budget and leave spare disk regions.
        runtime.append_shards = options.append_shards.map_or_else(
            || {
                (memory / 8 / region_size)
                    .min(budget / 4 / region_size)
                    .clamp(1, workers as u64) as u32
            },
            |n| n.get(),
        );
        runtime.l1_shards = (workers * 4).next_power_of_two();
        let mut io = PosixIoOptions::default();
        io.read_workers = workers;
        io.write_workers = workers.min(runtime.append_shards as usize);
        io.reclaim_workers = io.write_workers.div_ceil(4);
        runtime.io_engine = IoEngineOptions::Posix(io);
        let minimum_regions = u64::from(runtime.append_shards) + 1;
        let minimum_capacity = region_size
            .checked_mul(minimum_regions)
            .ok_or_else(|| StorageError::InvalidConfig("cache2 layout overflows".to_string()))?;
        let layout = |capacity| {
            let mut options = StorageOptions::new(capacity);
            options.region_size_bytes = region_size;
            // Bound the in-memory L2 index on hosts with a large disk and
            // little RAM. Otherwise retain cache2's 16 KiB entry estimate.
            let max_entries = runtime.managed_memory_limit_bytes / 256;
            if capacity / (16 * 1024) > max_entries as u64 {
                options.expected_entries = Some(max_entries);
            }
            options.build()
        };
        // Reject malformed geometry before searching for the largest layout.
        layout(minimum_capacity)?;
        let limit = runtime.managed_memory_limit_bytes;
        // The engine minimum includes one foreground read. Reserve space for
        // additional readers and a useful L1 while sizing an automatic disk.
        let extra_reads = (workers - 1) * region_size as usize;
        let target = if let Some(capacity) = &options.l1_capacity {
            runtime.l1_capacity_bytes = usize::try_from(capacity.as_u64())
                .map_err(|err| StorageError::InvalidConfig(err.to_string()))?;
            limit
        } else {
            runtime.l1_capacity_bytes = limit / 8;
            limit - extra_reads.min(limit / 8)
        };
        let mut low = minimum_regions;
        let mut high = budget / region_size;
        let mut storage = None;
        while low <= high {
            let regions = low + (high - low) / 2;
            // Oversized candidates may exceed the packed region count.
            if let Ok(candidate) = layout(regions * region_size)
                && candidate.peak_disk_bytes() <= budget
                && (config.disk_capacity.is_some()
                    || CacheConfig::new(candidate.clone(), runtime.clone())
                        .is_ok_and(|cache| cache.minimum_memory_bytes() <= target))
            {
                storage = Some(candidate);
                low = regions + 1;
            } else {
                high = regions - 1;
            }
        }
        let storage = storage.ok_or_else(|| {
            StorageError::InvalidConfig(
                "cache2 disk and memory budgets must fit append_shards + 1 regions and recovery metadata"
                    .to_string(),
            )
        })?;
        if options.l1_capacity.is_some() {
            return Ok(CacheConfig::new(storage, runtime)?);
        }
        // Fit L1 around fixed engine allocations and the extra read allowance.
        let mut high = target;
        runtime.l1_capacity_bytes = 0;
        let mut best = CacheConfig::new(storage.clone(), runtime.clone())?;
        let mut low = 1;
        while low <= high {
            let capacity = low + (high - low) / 2;
            runtime.l1_capacity_bytes = capacity;
            match CacheConfig::new(storage.clone(), runtime.clone()) {
                Ok(config) if config.minimum_memory_bytes() <= target => {
                    best = config;
                    low = capacity + 1;
                }
                _ => {
                    high = capacity - 1;
                }
            }
        }
        Ok(best)
    }

    pub async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.inner.get(key).await?.map(|value| value.to_vec()))
    }

    pub fn put(&self, key: &[u8], value: &[u8]) -> Result<(), StorageError> {
        self.inner.put(key, value)?;
        Ok(())
    }

    pub fn delete(&self, key: &[u8]) -> Result<(), StorageError> {
        self.inner.delete(key)?;
        Ok(())
    }

    /// Waits for accepted writes to publish without creating a recovery image.
    pub async fn drain(&self) -> Result<(), StorageError> {
        self.inner.drain().await?;
        Ok(())
    }

    pub async fn close(&self) -> Result<(), StorageError> {
        self.inner.close_warm().await?;
        Ok(())
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    pub fn statistics(&self) -> Result<StorageStatistics, StorageError> {
        let io = self.inner.snapshot()?.io;
        Ok(StorageStatistics {
            disk_read_bytes: io.read.buffered.bytes + io.read.direct.bytes,
            disk_write_bytes: io.write.buffered.bytes + io.write.direct.bytes,
            disk_read_ios: io.read.buffered.operations + io.read.direct.operations,
            disk_write_ios: io.write.buffered.operations + io.write.direct.operations,
        })
    }
}

#[cfg(test)]
mod tests {
    use bytesize::ByteSize;

    use super::*;
    use crate::Cache2Options;
    use crate::resources::Resources;

    #[test]
    fn automatic_disk_leaves_room_for_l1_on_small_hosts() {
        for (ram, disk) in [(512 * MIB, 64 << 40), (256 * MIB, 3 << 40)] {
            let host = Resources {
                cpus: 1,
                memory: ram,
            };
            let mut config = StorageConfig {
                data_dir: Default::default(),
                cache2: None,
                memory_capacity: host.managed_memory(64 << 20).into(),
                disk_capacity: None,
            };
            let cache = Cache2Engine::fit(&config, 1, disk).unwrap();
            let limit = config.memory_capacity.as_u64();
            assert!(cache.storage().region_size_bytes() <= limit / 16);
            assert!(cache.storage().peak_disk_bytes() <= disk);
            assert!(cache.minimum_memory_bytes() as u64 <= limit);
            assert!(cache.runtime().l1_capacity_bytes as u64 >= limit / 8);
            assert!(cache.storage().capacity_bytes() > 1 << 40);
            if ram == 512 * MIB {
                config.disk_capacity = Some(ByteSize::b(disk).into());
                assert!(Cache2Engine::configuration(&config).is_err());
            }
        }
    }

    #[test]
    fn cache_layout_scales_from_one_cpu_to_a_large_host() {
        for (cpus, ram, disk, workers, region_mib) in [
            (1, 512 * MIB, 512 * MIB, 1, 4),
            (1, 512 * MIB, 3 << 40, 1, 26),
            (64, 128 << 30, 3 << 40, 32, 32),
        ] {
            let host = Resources { cpus, memory: ram };
            let config = StorageConfig {
                data_dir: Default::default(),
                cache2: None,
                memory_capacity: host.managed_memory(64 << 20).into(),
                disk_capacity: None,
            };
            assert_eq!(config.workers(host.cpus), workers);
            let cache = Cache2Engine::fit(&config, config.workers(host.cpus), disk).unwrap();
            let runtime = cache.runtime();
            let storage = cache.storage();
            let IoEngineOptions::Posix(io) = runtime.io_engine else {
                panic!("expected POSIX")
            };
            assert_eq!(io.read_workers, workers);
            assert_eq!(io.write_workers, workers);
            assert_eq!(io.reclaim_workers, workers.div_ceil(4));
            assert_eq!(runtime.append_shards as usize, workers);
            assert_eq!(runtime.l1_shards, workers * 4);
            assert!(storage.peak_disk_bytes() <= disk);
            assert!(storage.capacity_bytes() > disk / 2);
            assert_eq!(storage.region_size_bytes(), region_mib * MIB);
            assert!(cache.minimum_memory_bytes() <= config.memory_capacity.as_u64() as usize);
            assert!(runtime.l1_capacity_bytes > 0);
            if cpus == 64 {
                assert!(runtime.l1_capacity_bytes > 64 << 30);
            }
        }
    }

    #[test]
    fn auto_l1_fits_fixed_allocations_and_explicit_options_are_validated() {
        let mut config = crate::Config::default().storage;
        config.memory_capacity = ByteSize::mib(512).into();
        config.disk_capacity = Some(ByteSize::mib(512).into());
        let automatic = Cache2Engine::configuration(&config).unwrap();
        assert!(automatic.minimum_memory_bytes() <= config.memory_capacity.as_u64() as usize);
        assert!(automatic.runtime().l1_capacity_bytes > 0);
        config.cache2 = Some(Cache2Options {
            region_size: Some(ByteSize::mib(8).into()),
            append_shards: Some(2.try_into().unwrap()),
            l1_capacity: Some(ByteSize::mib(32).into()),
        });
        let explicit = Cache2Engine::configuration(&config).unwrap();
        assert_eq!(
            explicit.storage().region_size_bytes(),
            ByteSize::mib(8).as_u64()
        );
        assert_eq!(explicit.runtime().append_shards, 2);
        assert_eq!(
            explicit.runtime().l1_capacity_bytes,
            ByteSize::mib(32).as_u64() as usize
        );
        config.cache2.as_mut().unwrap().l1_capacity = Some(ByteSize::b(0).into());
        let disabled = Cache2Engine::configuration(&config).unwrap();
        assert_eq!(disabled.runtime().l1_capacity_bytes, 0);
        config.cache2.as_mut().unwrap().region_size = Some(ByteSize::b(0).into());
        assert!(Cache2Engine::configuration(&config).is_err());
        config.cache2.as_mut().unwrap().region_size = Some(ByteSize::mib(8).into());
        config.cache2.as_mut().unwrap().l1_capacity = Some(ByteSize::gib(2).into());
        assert!(Cache2Engine::configuration(&config).is_err());
    }
}
