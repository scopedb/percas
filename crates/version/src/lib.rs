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

use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub branch: &'static str,
    pub commit: &'static str,
    pub commit_short: &'static str,
    pub clean: bool,
    pub source_time: &'static str,
    pub build_time: &'static str,
    pub rustc: &'static str,
    pub target: &'static str,
    pub version: &'static str,
}

pub const fn build_info() -> BuildInfo {
    let commit = env!("PERCAS_GIT_COMMIT_HASH");
    let commit_short = if commit.len() >= 8 {
        let (s, _) = commit.split_at(8);
        s
    } else {
        commit
    };

    BuildInfo {
        branch: env!("PERCAS_GIT_BRANCH"),
        commit,
        commit_short,
        clean: env!("PERCAS_GIT_CLEAN").eq_ignore_ascii_case("true"),
        source_time: env!("PERCAS_SOURCE_TIMESTAMP"),
        build_time: env!("PERCAS_BUILD_TIMESTAMP"),
        rustc: env!("PERCAS_RUSTC_VERSION"),
        target: env!("PERCAS_BUILD_TARGET"),
        version: env!("CARGO_PKG_VERSION"),
    }
}

pub const fn version() -> &'static str {
    concat!(
        "\nversion: ",
        env!("CARGO_PKG_VERSION"),
        "\nbranch: ",
        env!("PERCAS_GIT_BRANCH"),
        "\ncommit: ",
        env!("PERCAS_GIT_COMMIT_HASH"),
        "\nclean: ",
        env!("PERCAS_GIT_CLEAN"),
        "\nsource_time: ",
        env!("PERCAS_SOURCE_TIMESTAMP"),
        "\nbuild_time: ",
        env!("PERCAS_BUILD_TIMESTAMP"),
        "\nrustc: ",
        env!("PERCAS_RUSTC_VERSION"),
        "\ntarget: ",
        env!("PERCAS_BUILD_TARGET"),
    )
}
