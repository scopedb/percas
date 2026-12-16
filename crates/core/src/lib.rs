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

mod cache2;
mod config;
mod engine;
mod newtype;
mod runtime;
mod storage;

use std::num::NonZeroUsize;

use bytesize::ByteSize;
pub use cache2::*;
pub use config::*;
pub use engine::*;
pub use runtime::*;
pub use storage::*;

/// Returns the number of logical CPUs on the current machine.
// This method fills the gap that `std::thread::available_parallelism()`
// may return `Err` on some platforms, in which case we default to `1`.
#[track_caller]
pub fn num_cpus() -> NonZeroUsize {
    match std::thread::available_parallelism() {
        Ok(parallelism) => parallelism,
        Err(err) => {
            log::warn!("failed to fetch the available parallelism (fallback to 1): {err:?}");
            NonZeroUsize::new(1).unwrap()
        }
    }
}

pub fn available_memory() -> ByteSize {
    const RESERVED_MEMORY: ByteSize = ByteSize::mib(128);
    static MEMORY: std::sync::OnceLock<ByteSize> = std::sync::OnceLock::new();

    *MEMORY.get_or_init(|| {
        let mut sys = sysinfo::System::new().expect("system information must be supported");
        sys.refresh_memory();
        let mem = sys
            .cgroup_limits()
            .map_or_else(|| sys.total_memory(), |limits| limits.total_memory);
        let reserved = RESERVED_MEMORY.0;
        ByteSize(mem.saturating_sub(reserved).max(reserved))
    })
}
