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

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::LazyLock;

use bytesize::ByteSize;

use crate::RequestLimits;

#[derive(Clone, Copy)]
pub(crate) struct Resources {
    pub cpus: usize,
    pub memory: u64,
}

pub(crate) static HOST: LazyLock<Resources> = LazyLock::new(|| {
    let mut sys = sysinfo::System::new().expect("system information must be supported");
    sys.refresh_memory();
    let mut host = Resources {
        cpus: std::thread::available_parallelism().map_or(1, NonZeroUsize::get),
        memory: sys.total_memory(),
    };
    if cfg!(target_os = "linux")
        && let Ok(groups) = std::fs::read_to_string("/proc/self/cgroup")
    {
        host.apply_cgroups(Path::new("/sys/fs/cgroup"), &groups);
    }
    host
});

pub fn num_cpus() -> NonZeroUsize {
    NonZeroUsize::new(HOST.cpus).unwrap()
}

pub fn available_memory() -> ByteSize {
    HOST.managed_memory(RequestLimits::default().max_inflight_body_bytes)
}

impl Resources {
    pub fn managed_memory(self, inflight: usize) -> ByteSize {
        // Leave room for admitted uploads and process overhead even in small
        // containers. On larger hosts reserve at least 1/8 for non-cache use.
        let reserve = (self.memory / 8).max((self.memory / 16).saturating_add(inflight as u64));
        ByteSize(self.memory.saturating_sub(reserve))
    }

    pub fn requests(self) -> usize {
        (self.cpus.clamp(1, 64) * 8).min((self.memory / (32 << 20)).clamp(1, 512) as usize)
    }

    fn apply_cgroups(&mut self, root: &Path, groups: &str) {
        for line in groups.lines() {
            let mut fields = line.splitn(3, ':');
            let (Some(id), Some(controllers), Some(path)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let v2 = id == "0" && controllers.is_empty();
            let memory = v2 || controllers.split(',').any(|c| c == "memory");
            let cpu = v2 || controllers.split(',').any(|c| c == "cpu");
            if !memory && !cpu {
                continue;
            }
            let controller = if memory { "memory" } else { "cpu" };
            let mount = if v2 {
                root.to_owned()
            } else if root.join(controller).exists() {
                root.join(controller)
            } else {
                root.join(controllers)
            };
            let leaf = if path.split('/').any(|p| p == "..") {
                mount.clone()
            } else {
                mount.join(path.trim_start_matches('/'))
            };
            for dir in leaf.ancestors().take_while(|p| p.starts_with(&mount)) {
                let read = |name| std::fs::read_to_string(dir.join(name)).ok();
                if memory
                    && let Some(limit) = read(if v2 {
                        "memory.max"
                    } else {
                        "memory.limit_in_bytes"
                    })
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    && (v2 || limit < 1 << 60)
                    && limit < self.memory
                {
                    self.memory = limit;
                }
                if cpu {
                    let quota = if v2 {
                        read("cpu.max").and_then(|v| {
                            let mut parts = v.split_whitespace();
                            cpu_count(parts.next()?, parts.next()?)
                        })
                    } else {
                        read("cpu.cfs_quota_us")
                            .and_then(|q| cpu_count(&q, &read("cpu.cfs_period_us")?))
                    };
                    if let Some(count) = quota
                        && count < self.cpus
                    {
                        self.cpus = count;
                    }
                }
            }
        }
    }
}

fn cpu_count(quota: &str, period: &str) -> Option<usize> {
    let quota = NonZeroUsize::new(quota.trim().parse().ok()?)?;
    let period = NonZeroUsize::new(period.trim().parse().ok()?)?;
    Some(quota.get().div_ceil(period.get()))
}

pub(crate) fn disk_capacity(path: &Path) -> ByteSize {
    #[cfg(unix)]
    for dir in path.ancestors() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        match rustix::fs::statvfs(dir) {
            Ok(s) => {
                let unit = if s.f_frsize == 0 {
                    s.f_bsize
                } else {
                    s.f_frsize
                };
                return disk_budget(
                    s.f_bavail.saturating_mul(unit),
                    s.f_blocks.saturating_mul(unit),
                );
            }
            Err(rustix::io::Errno::NOENT) => continue,
            Err(_) => break,
        }
    }
    log::warn!(
        "unable to size cache volume at {}, using 512 MiB",
        path.display()
    );
    ByteSize::mib(512)
}

#[cfg(any(unix, test))]
fn disk_budget(available: u64, total: u64) -> ByteSize {
    ByteSize((available / 4 * 3).min(total / 5 * 4))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn unified_and_legacy_limits_include_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("pod/job")).unwrap();
        fs::write(root.join("pod/job/memory.max"), "max").unwrap();
        fs::write(root.join("pod/memory.max"), "536870912").unwrap();
        fs::write(root.join("pod/job/cpu.max"), "250000 100000").unwrap();
        fs::write(root.join("pod/cpu.max"), "100000 100000").unwrap();
        let host = Resources {
            cpus: 64,
            memory: 128 << 30,
        };
        let mut small = host;
        small.apply_cgroups(root, "0::/pod/job");
        assert_eq!((small.memory, small.cpus), (512 << 20, 1));
        fs::write(root.join("pod/job/memory.max"), "268435456").unwrap();
        fs::write(root.join("pod/cpu.max"), "max 100000").unwrap();
        let mut leaf = host;
        leaf.apply_cgroups(root, "0::/pod/job");
        assert_eq!((leaf.memory, leaf.cpus), (256 << 20, 3));

        fs::create_dir_all(root.join("memory/a/b")).unwrap();
        fs::create_dir_all(root.join("cpu,cpuacct/a/b")).unwrap();
        fs::write(
            root.join("memory/a/b/memory.limit_in_bytes"),
            "9223372036854771712",
        )
        .unwrap();
        fs::write(root.join("memory/a/memory.limit_in_bytes"), "1073741824").unwrap();
        fs::write(root.join("cpu,cpuacct/a/b/cpu.cfs_quota_us"), "-1").unwrap();
        fs::write(root.join("cpu,cpuacct/a/cpu.cfs_quota_us"), "150000").unwrap();
        fs::write(root.join("cpu,cpuacct/a/cpu.cfs_period_us"), "100000").unwrap();
        let mut legacy = host;
        legacy.apply_cgroups(root, "3:memory:/a/b\n4:cpu,cpuacct:/a/b");
        assert_eq!((legacy.memory, legacy.cpus), (1 << 30, 2));
    }

    #[test]
    fn budgets_scale_with_resources_and_uploads() {
        let small = Resources {
            cpus: 1,
            memory: 512 << 20,
        };
        let large = Resources {
            cpus: 64,
            memory: 128 << 30,
        };
        assert_eq!(small.managed_memory(64 << 20), ByteSize::mib(416));
        assert_eq!(small.managed_memory(128 << 20), ByteSize::mib(352));
        assert_eq!(large.managed_memory(64 << 20), ByteSize::gib(112));
        assert_eq!((small.requests(), large.requests()), (8, 512));
        assert_eq!(disk_budget(4 << 40, 6 << 40), ByteSize::tib(3));
        assert_eq!(disk_budget(0, 1 << 40), ByteSize::b(0));
    }
}
